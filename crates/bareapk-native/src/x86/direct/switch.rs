//! The way into guest code and out of it on Linux.

use std::arch::global_asm;
use std::mem::offset_of;
use std::sync::OnceLock;

use bareapk_os::fault::redirect::Record;
use bareapk_os::fault::{Context, Fault};

use crate::cpu::Cpu;
use crate::process::gate;

/// Why guest code has stopped.
pub mod reason {
    /// It wants the function of the host whose number is in the record.
    pub const HOST: u32 = 0;
    pub const SERVICE: u32 = 1;
    pub const FAULT: u32 = 2;
    pub const ATTENTION: u32 = 3;
}

/// Room for the state of all vector units that programs may use without asking for more.
const ROOM: usize = 4096;
/// The parts of that state that belong to guests: x87, SSE, AVX and AVX-512.
const PARTS: u64 = 0xe7;
/// The flag register when nothing is special.
pub const PLAIN_FLAGS: u64 = 0x202;
/// The control words that a program starts with.
const X87: u16 = 0x37f;
const MXCSR: u32 = 0x1f80;

/// Offsets in the state: the control words, the XMM registers, the list of parts.
const AT_MXCSR: usize = 24;
const AT_XMM: usize = 160;
const AT_PARTS: usize = 512;

/// The place of [`Switch::call`], which files know that stay when the program ends.
pub const CALL: usize = offset_of!(Switch, call);

pub static EXTENDED: OnceLock<usize> = OnceLock::new();

#[repr(C, align(64))]
pub struct Extended(pub [u8; ROOM]);

/// What the thread register `gs` points at while a guest runs.
#[repr(C, align(64))]
pub struct Switch {
    pub record: Record,
    /// Where the calls of the C library go, see [`calls`](super::calls).
    call: u64,
    pub cpu: *mut Cpu,
    host_stack: u64,
    /// Where the guest goes on, for the last jump of the way in.
    next: u64,
    /// 1 from the moment before the look at the flag for attention until the way out is done.
    pub inside: u32,
    /// The number of the function that the guest wants.
    pub function: u32,
    /// The control word of the vector unit of the guest.
    control: u32,
    parts: u32,
    /// The control word of the old floating point unit of the guest.
    x87: u16,
    pub extended: Extended,
    /// The state in `extended` is the one of the guest. Else only the registers for arguments count.
    pub is_extended: bool,
    pub fault: Option<Fault>,
}

/// Bytes of the state that the processor stores for the parts that the system has turned on.
pub fn extended_size() -> usize {
    (std::arch::x86_64::__cpuid_count(13, 0).ebx as usize).clamp(576, ROOM)
}

fn parts() -> u64 {
    // SAFETY: the caller has found out that the processor and the system know `XSAVE`.
    unsafe { read_parts() & PARTS }
}

#[target_feature(enable = "xsave")]
fn read_parts() -> u64 {
    // SAFETY: register 0 exists on every processor with `XSAVE`.
    unsafe { std::arch::x86_64::_xgetbv(0) }
}

impl Switch {
    pub fn new() -> Box<Switch> {
        Box::new(Switch {
            record: Record::default(),
            call: bareapk_direct_call as *const () as u64,
            cpu: std::ptr::null_mut(),
            host_stack: 0,
            next: 0,
            inside: 0,
            function: 0,
            control: MXCSR,
            parts: parts() as u32,
            x87: X87,
            extended: Extended([0; ROOM]),
            is_extended: false,
            fault: None,
        })
    }

    /// Makes `extended` the state of the guest when only its arguments are known.
    pub fn extend(&mut self, cpu: &Cpu) {
        if self.is_extended {
            return;
        }
        let e = &mut self.extended.0;
        e[..AT_PARTS + 64].fill(0);
        e[..2].copy_from_slice(&self.x87.to_le_bytes());
        e[AT_MXCSR..AT_MXCSR + 4].copy_from_slice(&self.control.to_le_bytes());
        for (i, v) in cpu.v[..8].iter().enumerate() {
            e[AT_XMM + 16 * i..][..16].copy_from_slice(&v.to_le_bytes());
        }
        e[AT_PARTS..AT_PARTS + 8].copy_from_slice(&3u64.to_le_bytes());
        self.is_extended = true;
    }

    /// Takes the state out of a signal.
    pub fn save_extended(&mut self, context: &Context<'_>) {
        let Some(all) = context.extended() else { return };
        let n = all.len().min(ROOM);
        self.extended.0[..n].copy_from_slice(&all[..n]);
        let place = AT_PARTS..AT_PARTS + 8;
        let has = u64::from_le_bytes(self.extended.0[place.clone()].try_into().unwrap_or([0; 8]));
        self.extended.0[place].copy_from_slice(&(has & self.parts as u64).to_le_bytes());
        self.control = context.vector_control();
    }

    /// Runs the guest from the state in `cpu` until something leads out.
    pub fn enter(&mut self, cpu: &mut Cpu) -> u32 {
        self.next = cpu.pc;
        if cpu.host_flags == 0 {
            cpu.host_flags = PLAIN_FLAGS as u32;
        }
        // SAFETY: the record and the state live through the call. All ways out come back here with the registers that a
        // function keeps.
        unsafe {
            let extended = self.is_extended as u32;
            bareapk_direct_enter((&raw mut *self).cast(), (&raw mut *cpu).cast(), extended)
        }
    }
}

/// Places in the code below.
pub struct Addresses {
    pub start: u64,
    /// Behind the look at the flag for attention.
    pub checked: u64,
    /// Behind the jump into the guest.
    pub gone: u64,
    /// Where stubs jump to.
    pub leave: u64,
    /// The end of every way out. The reason is in EAX.
    pub back: u64,
    pub end: u64,
}

unsafe extern "C" {
    fn bareapk_direct_enter(switch: *mut u8, cpu: *mut u8, extended: u32) -> u32;
    fn bareapk_direct_checked();
    fn bareapk_direct_gone();
    fn bareapk_direct_call();
    fn bareapk_direct_leave();
    fn bareapk_direct_back();
    fn bareapk_direct_end();
}

pub fn addresses() -> Addresses {
    let at = |f: unsafe extern "C" fn()| f as *const () as u64;
    Addresses {
        start: bareapk_direct_enter as *const () as u64,
        checked: at(bareapk_direct_checked),
        gone: at(bareapk_direct_gone),
        leave: at(bareapk_direct_leave),
        back: at(bareapk_direct_back),
        end: at(bareapk_direct_end),
    }
}

global_asm!(
    ".globl bareapk_direct_enter",
    "bareapk_direct_enter:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "sub rsp, 8",
    "stmxcsr [rsp]",
    "fnstcw [rsp + 4]",
    "mov [rdi + {stack}], rsp",
    "mov [rdi + {cpu}], rsi",
    "test edx, edx",
    "jz 2f",
    "mov eax, [rdi + {parts}]",
    "xor edx, edx",
    "xrstor64 [rdi + {extended}]",
    "jmp 3f",
    "2:",
    "movaps xmm0, [rsi + {v}]",
    "movaps xmm1, [rsi + {v} + 16]",
    "movaps xmm2, [rsi + {v} + 32]",
    "movaps xmm3, [rsi + {v} + 48]",
    "movaps xmm4, [rsi + {v} + 64]",
    "movaps xmm5, [rsi + {v} + 80]",
    "movaps xmm6, [rsi + {v} + 96]",
    "movaps xmm7, [rsi + {v} + 112]",
    "ldmxcsr [rdi + {control}]",
    "fldcw [rdi + {x87}]",
    "3:",
    // From here on a signal handler finds the way back to the host by itself.
    "wrgsbase rdi",
    "mov rax, [rsi + {tpidr}]",
    "wrfsbase rax",
    "mov byte ptr [rdi + {refuse}], 1",
    // An exchange, so that a thread that sets the flag now sees that this one is inside.
    "mov eax, 1",
    "xchg [rdi + {inside}], eax",
    "cmp dword ptr [rsi + {attention}], 0",
    ".globl bareapk_direct_checked",
    "bareapk_direct_checked:",
    "mov eax, {why_attention}",
    "jne bareapk_direct_back",
    "mov eax, [rsi + {flags}]",
    "push rax",
    "popfq",
    "mov rax, [rsi + {x}]",
    "mov rcx, [rsi + {x} + 8]",
    "mov rdx, [rsi + {x} + 16]",
    "mov rbx, [rsi + {x} + 24]",
    "mov rsp, [rsi + {x} + 32]",
    "mov rbp, [rsi + {x} + 40]",
    "mov rdi, [rsi + {x} + 56]",
    "mov r8, [rsi + {x} + 64]",
    "mov r9, [rsi + {x} + 72]",
    "mov r10, [rsi + {x} + 80]",
    "mov r11, [rsi + {x} + 88]",
    "mov r12, [rsi + {x} + 96]",
    "mov r13, [rsi + {x} + 104]",
    "mov r14, [rsi + {x} + 112]",
    "mov r15, [rsi + {x} + 120]",
    "mov rsi, [rsi + {x} + 48]",
    "jmp qword ptr gs:[{next}]",
    ".globl bareapk_direct_gone",
    "bareapk_direct_gone:",
    // A call of the C library. The system call in its place would lose R11 too.
    ".globl bareapk_direct_call",
    "bareapk_direct_call:",
    "mov r11d, {number}",
    // The guest calls a function of the host, or comes back from a call of the host with its result. Only R11 is free.
    ".globl bareapk_direct_leave",
    "bareapk_direct_leave:",
    "mov gs:[{function}], r11d",
    "mov r11, gs:[{cpu}]",
    "mov [r11 + {x}], rax",
    "mov [r11 + {x} + 8], rcx",
    "mov [r11 + {x} + 16], rdx",
    "mov [r11 + {x} + 24], rbx",
    "mov [r11 + {x} + 32], rsp",
    "mov [r11 + {x} + 40], rbp",
    "mov [r11 + {x} + 48], rsi",
    "mov [r11 + {x} + 56], rdi",
    "mov [r11 + {x} + 64], r8",
    "mov [r11 + {x} + 72], r9",
    "mov [r11 + {x} + 80], r10",
    "mov [r11 + {x} + 96], r12",
    "mov [r11 + {x} + 104], r13",
    "mov [r11 + {x} + 112], r14",
    "mov [r11 + {x} + 120], r15",
    "movaps [r11 + {v}], xmm0",
    "movaps [r11 + {v} + 16], xmm1",
    "movaps [r11 + {v} + 32], xmm2",
    "movaps [r11 + {v} + 48], xmm3",
    "movaps [r11 + {v} + 64], xmm4",
    "movaps [r11 + {v} + 80], xmm5",
    "movaps [r11 + {v} + 96], xmm6",
    "movaps [r11 + {v} + 112], xmm7",
    "mov dword ptr [r11 + {flags}], {plain}",
    "stmxcsr gs:[{control}]",
    "fnstcw gs:[{x87}]",
    "mov eax, {why_host}",
    ".globl bareapk_direct_back",
    "bareapk_direct_back:",
    // A signal on the way in can come after the flags of the guest. Code of the host needs this one clear.
    "cld",
    "rdgsbase rdi",
    "mov byte ptr [rdi + {refuse}], 0",
    "mov rcx, [rdi + {fs}]",
    "wrfsbase rcx",
    "mov rsp, [rdi + {stack}]",
    "mov dword ptr [rdi + {inside}], 0",
    "xor ecx, ecx",
    "wrgsbase rcx",
    "ldmxcsr [rsp]",
    "vzeroupper",
    // Only a stop in the middle of a function can leave the old floating point unit in use.
    "test eax, eax",
    "jz 4f",
    "fninit",
    "4:",
    "fldcw [rsp + 4]",
    "add rsp, 8",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
    ".globl bareapk_direct_end",
    "bareapk_direct_end:",
    stack = const offset_of!(Switch, host_stack),
    cpu = const offset_of!(Switch, cpu),
    parts = const offset_of!(Switch, parts),
    extended = const offset_of!(Switch, extended),
    control = const offset_of!(Switch, control),
    x87 = const offset_of!(Switch, x87),
    inside = const offset_of!(Switch, inside),
    function = const offset_of!(Switch, function),
    next = const offset_of!(Switch, next),
    refuse = const offset_of!(Switch, record) + offset_of!(Record, refuse),
    fs = const offset_of!(Switch, record) + offset_of!(Record, fs),
    x = const offset_of!(Cpu, x),
    v = const offset_of!(Cpu, v),
    tpidr = const offset_of!(Cpu, tpidr),
    flags = const offset_of!(Cpu, host_flags),
    attention = const offset_of!(Cpu, attention),
    plain = const PLAIN_FLAGS,
    why_attention = const reason::ATTENTION,
    why_host = const reason::HOST,
    number = const gate::CALL,
);
