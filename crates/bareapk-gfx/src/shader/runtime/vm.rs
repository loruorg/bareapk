//! Runs shader code on blocks of pixels. Each register holds one number for each pixel of the block, so the cost
//! of choosing an instruction is shared by all of them.

use std::cell::RefCell;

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
    pub output: [Slot; 4],
}

thread_local! {
    /// Register files that are not in use. A child shader needs its own.
    static FILES: RefCell<Vec<Vec<Lanes>>> = const { RefCell::new(Vec::new()) };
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
    out: &mut Quad,
    child: &mut RunChild<'_>,
) {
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
            Insn::Un(op, to, a) => {
                let v = *read(&regs, bank, a);
                unary(op, &mut regs[to as usize], &v);
            }
            Insn::Bin(op, to, a, b) => {
                let (a, b) = (*read(&regs, bank, a), *read(&regs, bank, b));
                binary(op, &mut regs[to as usize], &a, &b);
            }
            Insn::MulAdd(to, a, b, c) => {
                let (a, b, c) = (*read(&regs, bank, a), *read(&regs, bank, b), *read(&regs, bank, c));
                mul_add(&mut regs[to as usize], &a, &b, &c);
            }
            Insn::Select(to, c, a, b) => {
                let (c, a, b) = (*read(&regs, bank, c), *read(&regs, bank, a), *read(&regs, bank, b));
                select(&mut regs[to as usize], &c, &a, &b);
            }
            Insn::Masked { to, from, mask } => {
                let (m, v) = (*read(&regs, bank, mask), *read(&regs, bank, from));
                masked(&mut regs[to as usize], &m, &v);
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
    out.r = *read(&regs, bank, code.output[0]);
    out.g = *read(&regs, bank, code.output[1]);
    out.b = *read(&regs, bank, code.output[2]);
    out.a = *read(&regs, bank, code.output[3]);
    FILES.with_borrow_mut(|f| f.push(regs));
}

#[inline(always)]
fn read<'a>(regs: &'a [Lanes], bank: &'a [Lanes], s: Slot) -> &'a Lanes {
    if s & BANK != 0 { &bank[(s & !BANK) as usize] } else { &regs[s as usize] }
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
