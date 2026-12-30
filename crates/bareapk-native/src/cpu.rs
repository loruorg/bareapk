//! The state of a guest processor.
//!
//! It has the form of arm64. The other types keep their registers in the same places, see [`Abi`](crate::Abi).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Registers of one guest thread. The translators know the offsets of the fields, so the layout is fixed.
#[repr(C, align(16))]
#[derive(Clone, Default)]
pub struct Cpu {
    /// `x[31]` is a place that always holds zero, so a read of the zero register needs no test.
    pub x: [u64; 32],
    pub sp: u64,
    pub pc: u64,
    /// Condition flags in bits 28 to 31: V, C, Z, N.
    pub nzcv: u32,
    pub fpcr: u32,
    pub fpsr: u32,
    /// The condition flags while translated code runs, in the form of the host.
    pub(crate) host_flags: u32,
    pub tpidr: u64,
    /// The address, value and size of the last `LDXR`. Size 0: none.
    pub exclusive_addr: u64,
    pub exclusive_value: [u64; 2],
    pub exclusive_size: u32,
    /// Another thread wants this one to leave translated code.
    pub attention: u32,
    pub v: [u128; 32],
    /// Control words of the host's vector unit: for the guest, and for the code around it.
    pub(crate) control: [u32; 2],
    /// The table of this thread with the translations of jump targets.
    pub(crate) targets: u64,
    /// The stack of the host when translated code for x86-64 begins, and how far calls of the guest may move it. The limit is
    /// higher than each address when another thread wants attention, so that the code needs to look at one number only.
    pub(crate) stack: u64,
    pub(crate) limit: u64,
    /// Where the interpreter puts results that nobody wants, and why it has stopped.
    pub(crate) lost: u64,
    pub(crate) stopped: Stop,
    /// Code whose allocator tags its addresses, see [`decode_at`](crate::a64::decode::decode_at). Start and end.
    pub(crate) tagging: [u64; 2],
}

pub const N: u32 = 1 << 31;
pub const Z: u32 = 1 << 30;
pub const C: u32 = 1 << 29;
pub const V: u32 = 1 << 28;

/// Bits of FPCR that have an effect here: alternative half precision, default NaN, flush to zero, rounding mode.
pub const FPCR_MASK: u32 = 1 << 26 | 1 << 25 | 1 << 24 | 3 << 22;
/// The rules of x86 for a NaN: a new one has the sign, and of two, the first one is the result.
pub const FPCR_AH: u32 = 1 << 1;
pub const FPCR_DN: u32 = 1 << 25;
pub const FPCR_FZ: u32 = 1 << 24;
/// Bits of FPSR: saturation, input denormal, inexact, underflow, overflow, division by zero, invalid.
pub const FPSR_QC: u32 = 1 << 27;
pub const FPSR_IDC: u32 = 1 << 7;
pub const FPSR_IXC: u32 = 1 << 4;
pub const FPSR_UFC: u32 = 1 << 3;
pub const FPSR_OFC: u32 = 1 << 2;
pub const FPSR_DZC: u32 = 1 << 1;
pub const FPSR_IOC: u32 = 1;
pub const FPSR_MASK: u32 = FPSR_QC | 0x9f;

/// Makes a thread leave translated code.
///
/// # Safety
/// The state exists. Its thread can use it at the same time.
pub(crate) unsafe fn call_back(cpu: *mut Cpu) {
    // SAFETY: both are aligned, and all threads use them as atomic numbers while guest code runs.
    let (flag, limit) = unsafe {
        (AtomicU32::from_ptr(&raw mut (*cpu).attention), AtomicU64::from_ptr(&raw mut (*cpu).limit))
    };
    flag.store(1, Ordering::SeqCst);
    limit.store(u64::MAX, Ordering::SeqCst);
}

impl Cpu {
    /// Register 31 is zero.
    #[inline(always)]
    pub fn get(&self, r: u8) -> u64 {
        self.x[(r & 31) as usize]
    }

    /// A write to register 31 is lost.
    #[inline(always)]
    pub fn set(&mut self, r: u8, value: u64) {
        if r < 31 {
            self.x[r as usize] = value;
        }
    }

    /// Register 31 is the stack pointer.
    #[inline(always)]
    pub fn get_sp(&self, r: u8) -> u64 {
        if r == 31 { self.sp } else { self.x[(r & 31) as usize] }
    }

    #[inline(always)]
    pub fn set_sp(&mut self, r: u8, value: u64) {
        if r == 31 { self.sp = value } else { self.x[(r & 31) as usize] = value }
    }

    /// Writes 32 or 64 bits. The upper half becomes zero.
    #[inline(always)]
    pub fn put(&mut self, sf: bool, r: u8, value: u64) {
        self.set(r, if sf { value } else { value as u32 as u64 });
    }

    #[inline(always)]
    pub fn condition(&self, cond: u8) -> bool {
        condition(self.nzcv, cond)
    }
}

/// Tests one of the 16 conditions.
#[inline(always)]
pub fn condition(nzcv: u32, cond: u8) -> bool {
    let (n, z, c, v) = (nzcv & N != 0, nzcv & Z != 0, nzcv & C != 0, nzcv & V != 0);
    let base = match cond >> 1 {
        0 => z,
        1 => c,
        2 => n,
        3 => v,
        4 => c && !z,
        5 => n == v,
        6 => n == v && !z,
        // 14 and 15 are both "always".
        _ => return true,
    };
    base ^ (cond & 1 != 0)
}

/// Why the processor stopped. `pc` points at the instruction, except for `Service` and `Host`, where it points behind it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Stop {
    /// `SVC`.
    Service,
    /// `HLT` with this number: a call of a host function.
    Host(u16),
    Break(u16),
    Undefined,
    /// A division by zero, or one whose result has no room.
    Arithmetic,
    /// The budget is used up.
    #[default]
    Budget,
    /// Somebody set `attention`.
    Attention,
    /// `IC IVAU`: the instructions in the 64 bytes at this address have changed.
    Changed(u64),
}
