//! Runs shader code on blocks of pixels. Each register holds one number for each pixel of the block, so the cost
//! of choosing an instruction is shared by all of them.

use std::cell::RefCell;
use std::sync::Arc;

use super::machine::Machine;
use crate::raster::lanes::{Lanes, N, Quad};
use crate::raster::math;
use crate::raster::simd::kernels;

/// Where a value is: a register, or with [`BANK`] set a constant or a uniform.
pub type Slot = u16;
pub const BANK: Slot = 0x8000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Un {
    Move,
    Neg,
    Not,
    Abs,
    Sign,
    Floor,
    Ceil,
    Trunc,
    Sqrt,
    InvSqrt,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Exp,
    Log,
    Exp2,
    Log2,
    /// The curves of `toLinearSrgb` and `fromLinearSrgb`.
    SrgbToLinear,
    LinearToSrgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Less,
    LessEqual,
    Equal,
    NotEqual,
    /// For truth values, which are zero and one.
    And,
    Or,
    Atan2,
    Pow,
    /// `x - y * floor(x / y)`.
    Mod,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Insn {
    Un(Un, Slot, Slot),
    Bin(Bin, Slot, Slot, Slot),
    /// `a * b + c`
    MulAdd(Slot, Slot, Slot, Slot),
    /// `c ? a : b`
    Select(Slot, Slot, Slot, Slot),
    /// Writes only where the mask is set.
    Masked {
        to: Slot,
        from: Slot,
        mask: Slot,
    },
    /// Goes on at another place when the mask is set nowhere.
    JumpIfNone(Slot, u32),
    Jump(u32),
    SetCounter(u16, u32),
    /// Counts down and jumps back while there is something left.
    Repeat(u16, u32),
    /// A part that is machine code, see [`super::machine`].
    #[cfg_attr(not(any(target_arch = "x86_64", target_arch = "aarch64")), allow(dead_code))]
    Native(u16),
    /// Runs a child: a shader with x, y, a filter with a colour or a blender with two colours. The arguments
    /// and the four results lie in registers next to each other.
    Child {
        index: u16,
        args: Slot,
        to: Slot,
    },
}

impl Insn {
    /// The register that a step writes and what it reads. Not for control steps.
    pub fn touched(&self) -> (Option<Slot>, [Option<Slot>; 3]) {
        match *self {
            Insn::Un(_, t, a) => (Some(t), [Some(a), None, None]),
            Insn::Bin(_, t, a, b) => (Some(t), [Some(a), Some(b), None]),
            Insn::MulAdd(t, a, b, c) | Insn::Select(t, a, b, c) => (Some(t), [Some(a), Some(b), Some(c)]),
            Insn::Masked { to, from, mask } => (Some(to), [Some(from), Some(mask), Some(to)]),
            _ => (None, [None; 3]),
        }
    }

    /// Jumps, and children, which use more registers than others.
    pub fn is_control(&self) -> bool {
        matches!(
            self,
            Insn::Jump(_)
                | Insn::JumpIfNone(..)
                | Insn::Repeat(..)
                | Insn::SetCounter(..)
                | Insn::Child { .. }
                | Insn::Native(_)
        )
    }
}

/// Code with its sizes.
#[derive(Clone, Debug, Default)]
pub struct Code {
    pub insns: Vec<Insn>,
    pub registers: usize,
    pub counters: usize,
    /// First register of the arguments of `main`.
    pub input: Slot,
    pub output: Vec<Slot>,
    /// The parts that [`Insn::Native`] runs.
    pub machine: Option<Arc<Machine>>,
}

impl Code {
    /// Whether each use of a child is in the steps that always run, and gets the place of the pixel itself.
    pub fn reads_in_place(&self, child: u16) -> bool {
        let is_target = |k: usize| {
            self.insns.iter().any(|i| {
                matches!(i, Insn::Jump(t) | Insn::JumpIfNone(_, t) | Insn::Repeat(_, t) if *t as usize == k)
            })
        };
        // The registers that hold x and those that hold y.
        let mut places = [vec![self.input], vec![self.input + 1]];
        let mut insns = self.insns.iter().enumerate();
        for (k, insn) in insns.by_ref() {
            if is_target(k) {
                return false;
            }
            match *insn {
                Insn::Child { index, args, to } => {
                    if index == child && !(places[0].contains(&args) && places[1].contains(&(args + 1))) {
                        return false;
                    }
                    places.iter_mut().for_each(|p| p.retain(|r| !(to..to + 4).contains(r)));
                }
                Insn::SetCounter(..) => {}
                Insn::Jump(_) | Insn::JumpIfNone(..) | Insn::Repeat(..) | Insn::Native(_) => break,
                _ => {
                    let (to, _) = insn.touched();
                    let Some(to) = to else { return false };
                    let from = if let Insn::Un(Un::Move, _, from) = *insn { Some(from) } else { None };
                    for p in &mut places {
                        let is_copy = from.is_some_and(|f| p.contains(&f));
                        p.retain(|r| *r != to);
                        if is_copy {
                            p.push(to);
                        }
                    }
                }
            }
        }
        insns.all(|(_, i)| !matches!(i, Insn::Child { index, .. } if *index == child))
    }
}

thread_local! {
    /// Register files that are not in use. A child shader needs its own.
    static FILES: RefCell<Vec<Vec<Lanes>>> = const { RefCell::new(Vec::new()) };
}

/// Frees the register files of the calling thread.
pub(crate) fn forget_buffers() {
    FILES.take();
}

/// Runs the child with a number: its arguments, the count of pixels, and where the colours go.
pub type RunChild<'a> = dyn FnMut(usize, &[Lanes], usize, &mut Quad) + 'a;

/// Endless loops end here.
const MAX_JUMPS: u32 = 1 << 20;

/// Runs code for the first `n` pixels of a block.
pub fn run(
    code: &Code,
    bank: &[Lanes],
    n: usize,
    input: &[&Lanes],
    out: &mut [&mut Lanes],
    child: &mut RunChild<'_>,
) {
    let machine = code.machine.as_deref();
    let mut regs = FILES.with_borrow_mut(Vec::pop).unwrap_or_default();
    if regs.len() < code.registers {
        regs.resize(code.registers, Lanes::default());
    }
    for (i, v) in input.iter().enumerate() {
        regs[code.input as usize + i] = **v;
    }
    let mut counters = [0u32; 16];
    let mut many = Vec::new();
    let counters = if code.counters <= counters.len() {
        &mut counters[..]
    } else {
        many.resize(code.counters, 0);
        &mut many[..]
    };
    let mut at = 0;
    let mut jumps = 0;
    while let Some(insn) = code.insns.get(at) {
        at += 1;
        match *insn {
            Insn::Un(op, to, a) => with(&mut regs, bank, to, [a], |to, [a]| unary(op, to, a)),
            Insn::Bin(op, to, a, b) => with(&mut regs, bank, to, [a, b], |to, [a, b]| binary(op, to, a, b)),
            Insn::MulAdd(to, a, b, c) => {
                with(&mut regs, bank, to, [a, b, c], |to, [a, b, c]| mul_add(to, a, b, c));
            }
            Insn::Select(to, c, a, b) => {
                with(&mut regs, bank, to, [c, a, b], |to, [c, a, b]| select(to, c, a, b));
            }
            Insn::Masked { to, from, mask } => {
                with(&mut regs, bank, to, [mask, from], |to, [m, v]| masked(to, m, v));
            }
            Insn::JumpIfNone(mask, to) => {
                if read(&regs, bank, mask).0[..n].iter().all(|v| *v == 0.0) {
                    at = to as usize;
                }
            }
            Insn::Jump(to) => {
                at = to as usize;
                jumps += 1;
                if jumps > MAX_JUMPS {
                    break;
                }
            }
            Insn::SetCounter(slot, count) => counters[slot as usize] = count,
            Insn::Repeat(slot, to) => {
                let c = &mut counters[slot as usize];
                *c = c.saturating_sub(1);
                if *c > 0 {
                    at = to as usize;
                }
            }
            Insn::Native(part) => {
                if let Some(machine) = machine {
                    machine.run(part, &mut regs, bank);
                }
            }
            Insn::Child { index, args, to } => {
                let mut q = Quad::default();
                child(index as usize, &regs[args as usize..][..8.min(regs.len() - args as usize)], n, &mut q);
                let to = to as usize;
                regs[to] = q.r;
                regs[to + 1] = q.g;
                regs[to + 2] = q.b;
                regs[to + 3] = q.a;
            }
        }
    }
    for (to, from) in out.iter_mut().zip(&code.output) {
        **to = *read(&regs, bank, *from);
    }
    FILES.with_borrow_mut(|f| f.push(regs));
}

#[inline(always)]
fn read<'a>(regs: &'a [Lanes], bank: &'a [Lanes], s: Slot) -> &'a Lanes {
    if s & BANK != 0 { &bank[(s & !BANK) as usize] } else { &regs[s as usize] }
}

/// Calls `f` with a register to write and others to read. A register that is on both sides is copied.
#[inline(always)]
fn with<const K: usize>(
    regs: &mut [Lanes],
    bank: &[Lanes],
    to: Slot,
    from: [Slot; K],
    f: impl FnOnce(&mut Lanes, [&Lanes; K]),
) {
    // `contains` would be a call of its own for these few numbers.
    if from.iter().fold(false, |is_same, s| is_same | (*s == to)) {
        let copies = from.map(|s| *read(regs, bank, s));
        f(&mut regs[to as usize], copies.each_ref());
        return;
    }
    let sources: [*const Lanes; K] = from.map(|s| read(regs, bank, s) as *const Lanes);
    let target = &mut regs[to as usize];
    // SAFETY: each pointer comes from a reference to a register or to the bank that was checked above. None of
    // them is the target, and nothing else writes to the registers during the call.
    f(target, sources.map(|p| unsafe { &*p }));
}

/// One operation on single numbers. The compiler uses it to compute constants.
pub fn unary_one(op: Un, a: f32) -> f32 {
    let mut out = Lanes::default();
    unary(op, &mut out, &Lanes([a; N]));
    out.0[0]
}

pub fn binary_one(op: Bin, a: f32, b: f32) -> f32 {
    let mut out = Lanes::default();
    binary(op, &mut out, &Lanes([a; N]), &Lanes([b; N]));
    out.0[0]
}

#[inline(always)]
fn each(to: &mut Lanes, a: &Lanes, f: impl Fn(f32) -> f32) {
    for i in 0..N {
        to.0[i] = f(a.0[i]);
    }
}

#[inline(always)]
fn both(to: &mut Lanes, a: &Lanes, b: &Lanes, f: impl Fn(f32, f32) -> f32) {
    for i in 0..N {
        to.0[i] = f(a.0[i], b.0[i]);
    }
}

#[inline(always)]
fn truth(b: bool) -> f32 {
    if b { 1.0 } else { 0.0 }
}

kernels! {
    fn unary(op: Un, to: &mut Lanes, a: &Lanes) {
        match op {
            Un::Move => *to = *a,
            Un::Neg => each(to, a, |v| -v),
            Un::Not => each(to, a, |v| 1.0 - v),
            Un::Abs => each(to, a, f32::abs),
            Un::Sign => each(to, a, |v| if v > 0.0 { 1.0 } else if v < 0.0 { -1.0 } else { 0.0 }),
            Un::Floor => each(to, a, f32::floor),
            Un::Ceil => each(to, a, f32::ceil),
            Un::Trunc => each(to, a, f32::trunc),
            Un::Sqrt => each(to, a, f32::sqrt),
            Un::InvSqrt => each(to, a, |v| 1.0 / v.sqrt()),
            Un::Sin => each(to, a, math::sin),
            Un::Cos => each(to, a, math::cos),
            Un::Tan => each(to, a, |v| math::sin(v) / math::cos(v)),
            Un::Asin => each(to, a, f32::asin),
            Un::Acos => each(to, a, f32::acos),
            Un::Atan => each(to, a, f32::atan),
            Un::Exp => each(to, a, |v| math::exp2(v * std::f32::consts::LOG2_E)),
            Un::Log => each(to, a, |v| math::log2(v) * std::f32::consts::LN_2),
            Un::Exp2 => each(to, a, math::exp2),
            Un::Log2 => each(to, a, math::log2),
            Un::SrgbToLinear => each(to, a, |v| crate::color::Transfer::SRGB.to_linear(v)),
            Un::LinearToSrgb => each(to, a, |v| crate::color::Transfer::SRGB.from_linear(v)),
        }
    }

    fn binary(op: Bin, to: &mut Lanes, a: &Lanes, b: &Lanes) {
        match op {
            Bin::Add => both(to, a, b, |a, b| a + b),
            Bin::Sub => both(to, a, b, |a, b| a - b),
            Bin::Mul => both(to, a, b, |a, b| a * b),
            Bin::Div => both(to, a, b, |a, b| a / b),
            Bin::Min => both(to, a, b, |a, b| if b < a { b } else { a }),
            Bin::Max => both(to, a, b, |a, b| if a < b { b } else { a }),
            Bin::Less => both(to, a, b, |a, b| truth(a < b)),
            Bin::LessEqual => both(to, a, b, |a, b| truth(a <= b)),
            Bin::Equal => both(to, a, b, |a, b| truth(a == b)),
            Bin::NotEqual => both(to, a, b, |a, b| truth(a != b)),
            Bin::And => both(to, a, b, |a, b| a * b),
            Bin::Or => both(to, a, b, |a, b| if b > a { b } else { a }),
            Bin::Atan2 => both(to, a, b, f32::atan2),
            Bin::Pow => both(to, a, b, math::pow),
            Bin::Mod => both(to, a, b, |a, b| a - b * (a / b).floor()),
        }
    }

    fn mul_add(to: &mut Lanes, a: &Lanes, b: &Lanes, c: &Lanes) {
        for i in 0..N {
            to.0[i] = a.0[i] * b.0[i] + c.0[i];
        }
    }

    fn select(to: &mut Lanes, c: &Lanes, a: &Lanes, b: &Lanes) {
        for i in 0..N {
            to.0[i] = if c.0[i] != 0.0 { a.0[i] } else { b.0[i] };
        }
    }

    fn masked(to: &mut Lanes, m: &Lanes, v: &Lanes) {
        for i in 0..N {
            to.0[i] = if m.0[i] != 0.0 { v.0[i] } else { to.0[i] };
        }
    }
}
