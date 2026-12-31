//! What the front ends for guests other than arm64 share.
//!
//! There is one set of engines, and it runs instructions of arm64. A front end reads the code of another processor and
//! expands each instruction into some of arm64 that do the same. What arm64 cannot say, such as a condition for some
//! instructions or a call of the kernel, is an [`Item`] of its own.

// Hosts without a translator use only the interpreter.
#![cfg_attr(not(any(target_arch = "x86_64", target_arch = "aarch64")), allow(dead_code))]

pub mod interp;
pub mod region;
pub mod vectors;
pub mod words;

use crate::abi::Abi;
use crate::cpu::{Cpu, Stop};
use crate::functions::Function;

/// An operation that programs hardly use, or that arm64 has not. There is a function for it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Rare {
    Arm32(crate::a32::op::Op),
    X86(crate::x86::decode::Inst),
    /// A whole function of the C library.
    Function(Abi, Function),
}

impl Rare {
    /// Runs the operation. When something stops the processor, nothing has changed.
    pub fn run(&self, cpu: &mut Cpu) -> Option<Stop> {
        match self {
            Rare::Arm32(op) => (!crate::a32::rare::run(cpu, op)).then_some(Stop::Undefined),
            Rare::X86(i) => crate::x86::rare::run(cpu, i),
            Rare::Function(abi, f) => {
                crate::functions::run(cpu, *abi, *f);
                None
            }
        }
    }
}

/// A step of the expanded code.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Item {
    /// An instruction of arm64. It neither jumps nor uses its own address.
    Word(u32),
    /// Skips this many items when the condition is not true.
    Unless(u8, u16),
    Goto(u64),
    /// Goes to a function that comes back to the second address.
    Call(u64, u64),
    GotoIf(u8, u64),
    /// Goes to an address when the lower half of a register is zero, or when it is not.
    GotoIfZero {
        rn: u8,
        nonzero: bool,
        to: u64,
    },
    /// Goes to the address in a register.
    GotoReg(u8),
    /// The same for a function that comes back to an address.
    CallReg(u8, u64),
    /// Goes to the address in a register, which a call has left.
    Return(u8),
    /// Asks the kernel, and goes on at the address.
    Service(u64),
    Undefined,
    Breakpoint,
    /// The code behind this may be new.
    NewCode(u64),
    Rare(Rare),
}

/// Expanded code: items with the addresses of the instructions that they come from.
pub type Items = Vec<(Item, u64)>;

/// Where a program goes behind an instruction.
#[derive(Clone, Copy, Debug, Default)]
pub struct Edges {
    /// The target of a jump, if the instruction tells it.
    pub jump: Option<u64>,
    /// The jump is a call.
    pub call: bool,
    /// The instruction behind it, if the program can go on there.
    pub next: Option<u64>,
    /// Flags that may be read where nobody knows how the program goes on, or in a function that it calls.
    pub unknown: u8,
}

/// An instruction of another processor.
pub trait Line: Copy {
    /// Registers of arm64 with values for one instruction only: general ones and vectors.
    const TEMPORARY: (u32, u32);
    /// All flags. A front end chooses its own bits.
    const FLAGS: u8;
    /// How far an instruction can go into the next page.
    const LONGEST: u64;

    /// The place in this program for an address of the guest. `base` is the start of its memory.
    fn place(base: u64, at: u64) -> u64;

    /// Reads the instruction at an address.
    ///
    /// # Safety
    /// A fault here is one of the guest, which has jumped to nowhere. The caller guards against it.
    unsafe fn read(base: u64, at: u64) -> Self;

    /// The address, as the program counter has it.
    fn at(&self) -> u64;

    /// The address of the instruction behind it.
    fn next(&self) -> u64;

    fn edges(&self) -> Edges;

    /// The flags that it reads, and those that it writes in every case.
    fn flags(&self) -> (u8, u8);

    /// Expands instructions that follow each other. `live` has the flags that are read behind each one, `taken` those at the
    /// target of its jump. `loose` tells for an address whether its access to memory cannot be one that keeps an order.
    fn expand(lines: &[Self], live: &[u8], taken: &[u8], loose: &dyn Fn(u64) -> bool) -> Items;
}

/// The flags that are read behind each instruction, when `end` is what somebody reads behind the last one.
fn follow<L: Line>(lines: &[L], taken: &[u8], end: u8) -> (Vec<u8>, u8) {
    let mut live = vec![0; lines.len()];
    let mut now = end;
    for (i, l) in lines.iter().enumerate().rev() {
        live[i] = now;
        let (reads, writes) = l.flags();
        now = (now | taken[i]) & !writes | reads;
    }
    (live, now)
}
