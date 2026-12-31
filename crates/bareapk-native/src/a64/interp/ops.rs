//! Decoded code as a row of operations. Each has a function that does one thing with prepared operands, and calls the function
//! of the next operation. So the processor of the host has a jump for each place in the code of the guest, and can learn where
//! it goes.
//!
//! Instructions without a function of their own go through [`execute`]. The last operation of a row returns.

use super::super::cpu::{C, Cpu, Stop, condition};
use super::super::inst::*;
use super::integer::add_with_carry;
use super::memory::{read_at, write_at};
use super::{Flow, execute};
use crate::front::Rare;

/// What a row says when it ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    /// The program goes on at `pc`.
    Go,
    /// Something stops the processor. `stopped` in the state tells what.
    Stop,
}

type Run = fn(&mut Cpu, &Op) -> End;

/// One operation. What the operands mean depends on the function.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Op {
    run: Run,
    /// Places of registers, counted in words from the start of the state.
    a: u8,
    b: u8,
    c: u8,
    d: u8,
    n: u32,
    v: u64,
    pc: u64,
}

/// The place of the stack pointer, and one for results that nobody wants.
const SP: u8 = (std::mem::offset_of!(Cpu, sp) / 8) as u8;
const LOST: u8 = (std::mem::offset_of!(Cpu, lost) / 8) as u8;

/// Register 31 as zero, or as the stack pointer, for reading and for writing.
const fn from(r: u8) -> u8 {
    r
}

const fn from_sp(r: u8) -> u8 {
    if r == 31 { SP } else { r }
}

const fn to(r: u8) -> u8 {
    if r == 31 { LOST } else { r }
}

#[inline(always)]
fn get(c: &Cpu, r: u8) -> u64 {
    // SAFETY: all places are made by the functions above, and lie in the state, which begins with the registers.
    unsafe { *(&raw const *c).cast::<u64>().add(r as usize) }
}

#[inline(always)]
fn set(c: &mut Cpu, r: u8, v: u64) {
    // SAFETY: as in `get`.
    unsafe { *(&raw mut *c).cast::<u64>().add(r as usize) = v }
}

/// Writes 64 bits, or 32 with zeros above.
#[inline(always)]
fn put<const W: bool>(c: &mut Cpu, r: u8, v: u64) {
    set(c, r, if W { v } else { v as u32 as u64 });
}

/// Goes on `skip` operations behind the next one.
#[inline(always)]
fn next_after(c: &mut Cpu, o: &Op, skip: usize) -> End {
    // SAFETY: only the last operation of a row does not come here, and the builder of the row keeps `skip` inside of it.
    let n = unsafe { &*(&raw const *o).add(1 + skip) };
    (n.run)(c, n)
}

#[inline(always)]
fn next(c: &mut Cpu, o: &Op) -> End {
    next_after(c, o, 0)
}

/// Functions that compute a result from `$c` and `$o`, in the form for 64 and for 32 bits.
macro_rules! results {
    ($($name:ident => |$c:ident, $o:ident| $value:expr;)*) => {$(
        fn $name<const W: bool>($c: &mut Cpu, $o: &Op) -> End {
            let v = $value;
            put::<W>($c, $o.a, v);
            next($c, $o)
        }
    )*};
}

results! {
    constant => |c, o| o.v;
    copy => |c, o| get(c, o.b);
    add_imm => |c, o| get(c, o.b).wrapping_add(o.v);
    plus => |c, o| get(c, o.b).wrapping_add(get(c, o.c));
    minus => |c, o| get(c, o.b).wrapping_sub(get(c, o.c));
    add_shifted => |c, o| get(c, o.b).wrapping_add(get(c, o.c) << o.d);
    sub_shifted => |c, o| get(c, o.b).wrapping_sub(get(c, o.c) << o.d);
    add_low => |c, o| get(c, o.b).wrapping_add((get(c, o.c) as u32 as u64) << o.d);
    add_signed => |c, o| get(c, o.b).wrapping_add((get(c, o.c) as i32 as i64 as u64) << o.d);
    and_imm => |c, o| get(c, o.b) & o.v;
    or_imm => |c, o| get(c, o.b) | o.v;
    xor_imm => |c, o| get(c, o.b) ^ o.v;
    and => |c, o| get(c, o.b) & get(c, o.c);
    or => |c, o| get(c, o.b) | get(c, o.c);
    xor => |c, o| get(c, o.b) ^ get(c, o.c);
    and_not => |c, o| get(c, o.b) & !get(c, o.c);
    or_shifted => |c, o| get(c, o.b) | get(c, o.c) << o.d;
    // A part of a constant.
    keep => |c, o| get(c, o.b) & !(0xffff << o.c) | o.v;
    // Fields of bits: to the right and cut, or cut and to the left.
    field => |c, o| get(c, o.b) >> o.c & o.v;
    field_up => |c, o| (get(c, o.b) & o.v) << o.c;
    // To the left until the sign is at the top, and back.
    signed_field => |c, o| ((get(c, o.b) << o.c) as i64 >> o.d) as u64;
    insert => |c, o| get(c, o.b) & !(o.v << o.d) | (get(c, o.c) >> o.n & o.v) << o.d;
    shift_left => |c, o| get(c, o.b) << (get(c, o.c) as u32 & if W { 63 } else { 31 });
    multiply_add => |c, o| get(c, o.d).wrapping_add(get(c, o.b).wrapping_mul(get(c, o.c)));
    multiply_sub => |c, o| get(c, o.d).wrapping_sub(get(c, o.b).wrapping_mul(get(c, o.c)));
    choose => |c, o| if holds(c, o) { get(c, o.b) } else { get(c, o.c) };
    choose_plus => |c, o| if holds(c, o) { get(c, o.b) } else { get(c, o.c).wrapping_add(1) };
    choose_not => |c, o| if holds(c, o) { get(c, o.b) } else { !get(c, o.c) };
    choose_minus => |c, o| if holds(c, o) { get(c, o.b) } else { get(c, o.c).wrapping_neg() };
}

fn shift_right<const W: bool>(c: &mut Cpu, o: &Op) -> End {
    let (v, by) = (get(c, o.b), get(c, o.c) as u32);
    set(c, o.a, if W { v >> (by & 63) } else { (v as u32 >> (by & 31)) as u64 });
    next(c, o)
}

/// Products of 32 bits with a sum of 64.
fn multiply_long<const SIGNED: bool>(c: &mut Cpu, o: &Op) -> End {
    let (x, y) = (get(c, o.b), get(c, o.c));
    let product = match SIGNED {
        true => (x as i32 as i64).wrapping_mul(y as i32 as i64) as u64,
        false => (x as u32 as u64).wrapping_mul(y as u32 as u64),
    };
    set(c, o.a, get(c, o.d).wrapping_add(product));
    next(c, o)
}

const ADD: u8 = 0;
const SUB: u8 = 1;
const AND: u8 = 2;
const OR: u8 = 3;
const XOR: u8 = 4;

/// The second operand is shifted by `d` bits in the way that `n` says, and `v` turns its bits or nothing.
fn with_shifted<const W: bool, const OP: u8>(c: &mut Cpu, o: &Op) -> End {
    let (x, y, by) = (get(c, o.b), get(c, o.c), o.d as u32);
    let y = match (o.n, W) {
        (0, _) => y << by,
        (1, true) => y >> by,
        (1, false) => (y as u32 >> by) as u64,
        (2, true) => (y as i64 >> by) as u64,
        (2, false) => (y as i32 >> by) as u64,
        (_, true) => y.rotate_right(by),
        (_, false) => (y as u32).rotate_right(by) as u64,
    } ^ o.v;
    let r = match OP {
        ADD => x.wrapping_add(y),
        SUB => x.wrapping_sub(y),
        AND => x & y,
        OR => x | y,
        _ => x ^ y,
    };
    put::<W>(c, o.a, r);
    next(c, o)
}

/// Bits in reverse order, bytes in reverse order, and zeros at the upper end.
const BITS: u8 = 0;
const BYTES: u8 = 1;
const ZEROS_ABOVE: u8 = 2;

fn turn<const W: bool, const HOW: u8>(c: &mut Cpu, o: &Op) -> End {
    let v = get(c, o.b);
    let r = match (HOW, W) {
        (BITS, true) => v.reverse_bits(),
        (BITS, false) => (v as u32).reverse_bits() as u64,
        (BYTES, true) => v.swap_bytes(),
        (BYTES, false) => (v as u32).swap_bytes() as u64,
        (_, true) => v.leading_zeros() as u64,
        (_, false) => (v as u32).leading_zeros() as u64,
    };
    set(c, o.a, r);
    next(c, o)
}

/// Bits from the middle of two registers.
fn extract<const W: bool>(c: &mut Cpu, o: &Op) -> End {
    let (high, low) = (get(c, o.b), get(c, o.c));
    let r = if W {
        ((high as u128) << 64 | low as u128) >> o.d
    } else {
        (((high as u32 as u64) << 32 | low as u32 as u64) >> o.d) as u32 as u128
    };
    set(c, o.a, r as u64);
    next(c, o)
}

fn divide<const W: bool, const SIGNED: bool>(c: &mut Cpu, o: &Op) -> End {
    let (x, y) = (get(c, o.b), get(c, o.c));
    let r = match (W, SIGNED) {
        (true, false) => x.checked_div(y).unwrap_or(0),
        (false, false) => (x as u32).checked_div(y as u32).unwrap_or(0) as u64,
        (true, true) if y != 0 => (x as i64).wrapping_div(y as i64) as u64,
        (false, true) if y as u32 != 0 => (x as i32).wrapping_div(y as i32) as u32 as u64,
        _ => 0,
    };
    set(c, o.a, r);
    next(c, o)
}

fn multiply_high<const SIGNED: bool>(c: &mut Cpu, o: &Op) -> End {
    let (x, y) = (get(c, o.b), get(c, o.c));
    let r = match SIGNED {
        true => (x as i64 as i128 * y as i64 as i128) as u128,
        false => x as u128 * y as u128,
    };
    set(c, o.a, (r >> 64) as u64);
    next(c, o)
}

/// A condition as one bit for each value of the flags.
fn table_of(cond: u8) -> u32 {
    (0..16).filter(|f| condition(f << 28, cond)).fold(0, |t, f| t | 1 << f)
}

#[inline(always)]
fn holds(c: &Cpu, o: &Op) -> bool {
    o.n >> (c.nzcv >> 28) & 1 != 0
}

// Sums with flags. `v` is the second operand, or it is in a register.

fn sum_flags<const W: bool, const SUB: bool, const IMM: bool>(c: &mut Cpu, o: &Op) -> End {
    let b = if IMM { o.v } else { get(c, o.c) };
    let (r, f) = add_with_carry(W, get(c, o.b), if SUB { !b } else { b }, SUB);
    c.nzcv = f;
    set(c, o.a, r);
    next(c, o)
}

/// Compares when a condition is true, and takes the flags from `v` otherwise. `c` is a register or a small constant.
fn compare_if<const W: bool, const SUB: bool, const IMM: bool>(c: &mut Cpu, o: &Op) -> End {
    c.nzcv = if holds(c, o) {
        let b = if IMM { o.c as u64 } else { get(c, o.c) };
        add_with_carry(W, get(c, o.b), if SUB { !b } else { b }, SUB).1
    } else {
        o.v as u32
    };
    next(c, o)
}

fn and_flags<const W: bool, const IMM: bool>(c: &mut Cpu, o: &Op) -> End {
    let r = get(c, o.b) & if IMM { o.v } else { get(c, o.c) };
    let r = if W { r } else { r as u32 as u64 };
    let negative = if W { r >> 63 } else { r >> 31 } as u32;
    c.nzcv = negative << 31 | ((r == 0) as u32) << 30;
    set(c, o.a, r);
    next(c, o)
}

fn add_carry<const W: bool, const SUB: bool>(c: &mut Cpu, o: &Op) -> End {
    let b = get(c, o.c);
    let b = if SUB { !b } else { b };
    put::<W>(c, o.a, get(c, o.b).wrapping_add(b).wrapping_add((c.nzcv & C != 0) as u64));
    next(c, o)
}

// Memory. `pc` is right at each access, because it can fault.

/// Kinds of loads: with zeros above, with the sign up to 64 bits, and up to 32.
const ZEROS: u8 = 0;
const SIGN: u8 = 1;
const SHORT_SIGN: u8 = 2;

#[inline(always)]
fn load_value<const SIZE: u8, const KIND: u8>(at: u64) -> u64 {
    // SAFETY: a fault goes to the guest.
    let (v, long) = unsafe {
        match SIZE {
            0 => {
                let v = read_at::<u8>(at);
                (v as u64, v as i8 as i64)
            }
            1 => {
                let v = read_at::<u16>(at);
                (v as u64, v as i16 as i64)
            }
            2 => {
                let v = read_at::<u32>(at);
                (v as u64, v as i32 as i64)
            }
            _ => {
                let v = read_at::<u64>(at);
                (v, v as i64)
            }
        }
    };
    match KIND {
        ZEROS => v,
        SIGN => long as u64,
        _ => long as u32 as u64,
    }
}

#[inline(always)]
fn store_value<const SIZE: u8>(at: u64, v: u64) {
    // SAFETY: as in `load_value`.
    unsafe {
        match SIZE {
            0 => write_at(at, v as u8),
            1 => write_at(at, v as u16),
            2 => write_at(at, v as u32),
            _ => write_at(at, v),
        }
    }
}

fn load<const SIZE: u8, const KIND: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let v = load_value::<SIZE, KIND>(get(c, o.b).wrapping_add(o.v));
    set(c, o.a, v);
    next(c, o)
}

fn store<const SIZE: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    store_value::<SIZE>(get(c, o.b).wrapping_add(o.v), get(c, o.a));
    next(c, o)
}

/// An access at the base with a change of the base by `v`. With `BEFORE`, the access is at the new base.
fn load_moved<const SIZE: u8, const BEFORE: bool>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let base = get(c, o.b);
    let moved = base.wrapping_add(o.v);
    let v = load_value::<SIZE, ZEROS>(if BEFORE { moved } else { base });
    set(c, o.b, moved);
    set(c, o.a, v);
    next(c, o)
}

fn store_moved<const SIZE: u8, const BEFORE: bool>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let base = get(c, o.b);
    let moved = base.wrapping_add(o.v);
    store_value::<SIZE>(if BEFORE { moved } else { base }, get(c, o.a));
    set(c, o.b, moved);
    next(c, o)
}

/// How the index of an access becomes a number of 64 bits.
const WHOLE: u8 = 0;
const LOW: u8 = 1;
const LOW_SIGNED: u8 = 2;

#[inline(always)]
fn indexed<const EXT: u8>(c: &Cpu, o: &Op) -> u64 {
    let x = get(c, o.c);
    let x = match EXT {
        WHOLE => x,
        LOW => x as u32 as u64,
        _ => x as i32 as i64 as u64,
    };
    get(c, o.b).wrapping_add(x << o.d)
}

fn load_indexed<const SIZE: u8, const KIND: u8, const EXT: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let v = load_value::<SIZE, KIND>(indexed::<EXT>(c, o));
    set(c, o.a, v);
    next(c, o)
}

fn store_indexed<const SIZE: u8, const EXT: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    store_value::<SIZE>(indexed::<EXT>(c, o), get(c, o.a));
    next(c, o)
}

/// Two registers. `n` has the change of the base: 0 for none, else before or behind the access.
fn load_pair<const SIZE: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let base = get(c, o.b);
    let moved = base.wrapping_add(o.v);
    let at = if o.n == AFTER { base } else { moved };
    let first = load_value::<SIZE, ZEROS>(at);
    let second = load_value::<SIZE, ZEROS>(at.wrapping_add(1 << SIZE));
    if o.n != STAYS {
        set(c, o.b, moved);
    }
    set(c, o.a, first);
    set(c, o.c, second);
    next(c, o)
}

fn store_pair<const SIZE: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let base = get(c, o.b);
    let moved = base.wrapping_add(o.v);
    let at = if o.n == AFTER { base } else { moved };
    store_value::<SIZE>(at, get(c, o.a));
    store_value::<SIZE>(at.wrapping_add(1 << SIZE), get(c, o.c));
    if o.n != STAYS {
        set(c, o.b, moved);
    }
    next(c, o)
}

const STAYS: u32 = 0;
const BEFORE: u32 = 1;
const AFTER: u32 = 2;

fn change(index: Index) -> u32 {
    match index {
        Index::Offset => STAYS,
        Index::Pre => BEFORE,
        Index::Post => AFTER,
    }
}

// Jumps, which end a row or go on in it.

fn go(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.v;
    End::Go
}

fn go_and_link(c: &mut Cpu, o: &Op) -> End {
    c.x[30] = o.pc.wrapping_add(4);
    c.pc = o.v;
    End::Go
}

fn go_if(c: &mut Cpu, o: &Op) -> End {
    if holds(c, o) {
        c.pc = o.v;
        return End::Go;
    }
    next(c, o)
}

fn go_if_zero<const W: bool, const NOT: bool>(c: &mut Cpu, o: &Op) -> End {
    let v = get(c, o.b);
    if (if W { v == 0 } else { v as u32 == 0 }) != NOT {
        c.pc = o.v;
        return End::Go;
    }
    next(c, o)
}

fn go_if_bit<const SET: bool>(c: &mut Cpu, o: &Op) -> End {
    if (get(c, o.b) >> o.c & 1 != 0) == SET {
        c.pc = o.v;
        return End::Go;
    }
    next(c, o)
}

fn go_to_register(c: &mut Cpu, o: &Op) -> End {
    c.pc = get(c, o.b);
    End::Go
}

fn call_register(c: &mut Cpu, o: &Op) -> End {
    let to = get(c, o.b);
    c.x[30] = o.pc.wrapping_add(4);
    c.pc = to;
    End::Go
}

/// Goes over some operations when a condition is not true.
fn skip_unless(c: &mut Cpu, o: &Op) -> End {
    let skip = if holds(c, o) { 0 } else { o.v as usize };
    next_after(c, o, skip)
}

/// The rest of the instructions.
fn other(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    // SAFETY: the row keeps its instructions, and `v` leads to one of them in all operations with this function.
    let i = unsafe { &*(o.v as usize as *const Inst) };
    match execute(c, i) {
        Flow::Next => next(c, o),
        Flow::Jump => End::Go,
        Flow::Stop(s) => halt(c, s),
    }
}

fn rare(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    // SAFETY: as in `other`, for the operations of front ends.
    let r = unsafe { &*(o.v as usize as *const Rare) };
    match r.run(c) {
        Some(s) => halt(c, s),
        None => next(c, o),
    }
}

fn halt(c: &mut Cpu, s: Stop) -> End {
    c.stopped = s;
    End::Stop
}

/// What stops the program at once, by `n`, with the address where it goes on.
const STOPS: [Stop; 3] = [Stop::Service, Stop::Undefined, Stop::Break(0)];

fn stop(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.v;
    halt(c, STOPS[o.n as usize % STOPS.len()])
}

/// The code in the 64 bytes around the next instruction may be new. `v` has its address, `n` nothing.
fn new_code(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.v;
    halt(c, Stop::Changed(o.pc & !63))
}

/// Operations in their order, with what they point at.
pub struct Row {
    ops: Box<[Op]>,
    /// Instructions and rare operations to which operations point.
    _insts: Box<[Inst]>,
    _rare: Box<[Rare]>,
}

impl Row {
    #[inline(always)]
    pub fn run(&self, c: &mut Cpu) -> End {
        let first = &self.ops[0];
        (first.run)(c, first)
    }

    /// How many operations it has.
    pub fn count(&self) -> usize {
        self.ops.len()
    }
}

/// Makes rows.
#[derive(Default)]
pub struct Builder {
    ops: Vec<Op>,
    insts: Vec<Inst>,
    rare: Vec<Rare>,
    /// Operations whose `v` leads to one of the instructions, or of the rare operations, by its number until the row is ready.
    to_insts: Vec<usize>,
    to_rare: Vec<usize>,
}

const NOTHING: Op = Op { run: stop, a: LOST, b: 31, c: 31, d: 31, n: 0, v: 0, pc: 0 };

/// Chooses the form of a function for 64 or 32 bits.
macro_rules! wide {
    ($wide:expr, $name:ident $(, $more:tt)*) => {
        if $wide { $name::<true $(, $more)*> as Run } else { $name::<false $(, $more)*> as Run }
    };
}

macro_rules! by_size {
    ($size:expr, $name:ident $(, $more:tt)*) => {
        match $size {
            0 => $name::<0 $(, $more)*> as Run,
            1 => $name::<1 $(, $more)*> as Run,
            2 => $name::<2 $(, $more)*> as Run,
            _ => $name::<3 $(, $more)*> as Run,
        }
    };
}

// Behind the macros, which it uses.
mod floats;

impl Builder {
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    fn put(&mut self, pc: u64, op: Op) {
        self.ops.push(Op { pc, ..op });
    }

    /// The program goes on at an address. This or another jump without a condition must be the last operation.
    pub fn go(&mut self, pc: u64, to: u64) {
        self.put(pc, Op { run: go, v: to, ..NOTHING });
    }

    pub fn go_if(&mut self, pc: u64, cond: u8, to: u64) {
        self.put(pc, Op { run: go_if, n: table_of(cond), v: to, ..NOTHING });
    }

    pub fn go_if_zero(&mut self, pc: u64, rn: u8, nonzero: bool, to: u64) {
        let run: Run = if nonzero { go_if_zero::<false, true> } else { go_if_zero::<false, false> };
        self.put(pc, Op { run, b: from(rn), v: to, ..NOTHING });
    }

    pub fn go_to_register(&mut self, pc: u64, rn: u8) {
        self.put(pc, Op { run: go_to_register, b: from(rn), ..NOTHING });
    }

    /// The next `count` operations run only when a condition is true.
    pub fn unless(&mut self, pc: u64, cond: u8, count: usize) {
        self.put(pc, Op { run: skip_unless, n: table_of(cond), v: count as u64, ..NOTHING });
    }

    /// Stops the processor. The program goes on at `next`.
    pub fn stop(&mut self, pc: u64, why: Stop, next: u64) {
        let n = STOPS.iter().position(|s| *s == why).unwrap_or(1) as u32;
        self.put(pc, Op { run: stop, n, v: next, ..NOTHING });
    }

    /// Code around `place`, an address in this program, may be new.
    pub fn new_code(&mut self, place: u64, next: u64) {
        self.put(place, Op { run: new_code, v: next, ..NOTHING });
    }

    pub fn rare(&mut self, pc: u64, r: Rare) {
        self.to_rare.push(self.ops.len());
        self.put(pc, Op { run: rare, v: self.rare.len() as u64, ..NOTHING });
        self.rare.push(r);
    }

    /// Ends the row. The program goes on at `next` when no operation has led it to another place.
    pub fn finish(mut self, next: u64) -> Row {
        self.go(next, next);
        // An operation that skips others must find one behind them.
        let count = self.ops.len();
        for (i, o) in self.ops.iter_mut().enumerate() {
            if std::ptr::fn_addr_eq(o.run, skip_unless as Run) && o.v >= (count - i - 1) as u64 {
                o.v = (count - i - 2) as u64;
            }
        }
        let (insts, rare): (Box<[Inst]>, Box<[Rare]>) = (self.insts.into(), self.rare.into());
        for at in self.to_insts {
            self.ops[at].v = &raw const insts[self.ops[at].v as usize] as u64;
        }
        for at in self.to_rare {
            self.ops[at].v = &raw const rare[self.ops[at].v as usize] as u64;
        }
        Row { ops: self.ops.into(), _insts: insts, _rare: rare }
    }

    /// The way through [`execute`].
    fn other(&mut self, i: &Inst) -> Op {
        self.to_insts.push(self.ops.len());
        self.insts.push(*i);
        Op { run: other, v: self.insts.len() as u64 - 1, ..NOTHING }
    }

    /// Adds an instruction. Jumps with a condition go on in the row when they do not jump.
    pub fn inst(&mut self, pc: u64, i: &Inst) {
        let op = match self.quick(pc, i) {
            Some(op) => op,
            None => floats::quick(self, i).unwrap_or_else(|| self.other(i)),
        };
        self.put(pc, op);
    }

    /// An operation on bits whose second operand is shifted, or turned around.
    fn logic_shifted(&self, i: &Inst) -> Option<Op> {
        let Inst::LogicReg { sf, op, invert, rd, rn, rm, shift, amount } = *i else { return None };
        let run = match op {
            Logic::And => wide!(sf, with_shifted, AND),
            Logic::Orr => wide!(sf, with_shifted, OR),
            Logic::Eor => wide!(sf, with_shifted, XOR),
            Logic::Ands => return None,
        };
        let v = if invert { u64::MAX } else { 0 };
        Some(Op { run, a: to(rd), b: from(rn), c: from(rm), d: amount, n: shift as u32, v, ..NOTHING })
    }

    /// The operation for an instruction with a function of its own.
    fn quick(&mut self, pc: u64, i: &Inst) -> Option<Op> {
        let there = |offset: i32| pc.wrapping_add(offset as i64 as u64);
        Some(match *i {
            Inst::AddImm { sf, sub, flags, rd, rn, imm } => {
                let v = imm as u64;
                let b = from_sp(rn);
                if flags {
                    let run = match sub {
                        true => wide!(sf, sum_flags, true, true),
                        false => wide!(sf, sum_flags, false, true),
                    };
                    return Some(Op { run, a: to(rd), b, v, ..NOTHING });
                }
                let v = if sub { v.wrapping_neg() } else { v };
                let run = if v == 0 { wide!(sf, copy) } else { wide!(sf, add_imm) };
                Op { run, a: from_sp(rd), b, v, ..NOTHING }
            }
            Inst::AddReg { sf, sub, flags, rd, rn, rm, shift: Shift::Lsl, amount } => {
                let run = match (flags, sub, amount) {
                    (true, true, 0) => wide!(sf, sum_flags, true, false),
                    (true, false, 0) => wide!(sf, sum_flags, false, false),
                    (true, ..) => return None,
                    (_, true, 0) => wide!(sf, minus),
                    (_, false, 0) => wide!(sf, plus),
                    (_, true, _) => wide!(sf, sub_shifted),
                    (_, false, _) => wide!(sf, add_shifted),
                };
                Op { run, a: to(rd), b: from(rn), c: from(rm), d: amount, ..NOTHING }
            }
            Inst::AddReg { sf, sub, flags: false, rd, rn, rm, shift, amount } => {
                let run = if sub { wide!(sf, with_shifted, SUB) } else { wide!(sf, with_shifted, ADD) };
                Op { run, a: to(rd), b: from(rn), c: from(rm), d: amount, n: shift as u32, ..NOTHING }
            }
            Inst::AddExt { sf, sub: false, flags: false, rd, rn, rm, ext, amount } => {
                let run = match ext {
                    Extend::Uxtw => wide!(sf, add_low),
                    Extend::Sxtw => wide!(sf, add_signed),
                    Extend::Uxtx | Extend::Sxtx => wide!(sf, add_shifted),
                    _ => return None,
                };
                Op { run, a: from_sp(rd), b: from_sp(rn), c: from(rm), d: amount, ..NOTHING }
            }
            Inst::AddCarry { sf, sub, flags: false, rd, rn, rm } => {
                let run = if sub { wide!(sf, add_carry, true) } else { wide!(sf, add_carry, false) };
                Op { run, a: to(rd), b: from(rn), c: from(rm), ..NOTHING }
            }
            Inst::LogicImm { sf, op, rd, rn, imm } => {
                let (run, a) = match op {
                    Logic::And => (wide!(sf, and_imm), from_sp(rd)),
                    Logic::Orr if rn == 31 => (wide!(sf, constant), from_sp(rd)),
                    Logic::Orr => (wide!(sf, or_imm), from_sp(rd)),
                    Logic::Eor => (wide!(sf, xor_imm), from_sp(rd)),
                    Logic::Ands => (wide!(sf, and_flags, true), to(rd)),
                };
                Op { run, a, b: from(rn), v: imm, ..NOTHING }
            }
            Inst::LogicReg { sf, op, invert, rd, rn, rm, shift: Shift::Lsl, amount } => {
                let run = match (op, invert, amount) {
                    (Logic::Orr, false, 0) if rn == 31 => {
                        return Some(Op { run: wide!(sf, copy), a: to(rd), b: from(rm), ..NOTHING });
                    }
                    (Logic::Orr, false, 0) => wide!(sf, or),
                    (Logic::Orr, false, _) => wide!(sf, or_shifted),
                    (Logic::And, false, 0) => wide!(sf, and),
                    (Logic::And, true, 0) => wide!(sf, and_not),
                    (Logic::Eor, false, 0) => wide!(sf, xor),
                    (Logic::Ands, false, 0) => wide!(sf, and_flags, false),
                    _ => return self.logic_shifted(i),
                };
                Op { run, a: to(rd), b: from(rn), c: from(rm), d: amount, ..NOTHING }
            }
            Inst::LogicReg { .. } => return self.logic_shifted(i),
            Inst::Extract { sf, rd, rn, rm, lsb } => {
                Op { run: wide!(sf, extract), a: to(rd), b: from(rn), c: from(rm), d: lsb, ..NOTHING }
            }
            Inst::CondCompare { sf, sub, imm, rn, rm, nzcv, cond } => {
                let run = match (sub, imm) {
                    (true, true) => wide!(sf, compare_if, true, true),
                    (true, false) => wide!(sf, compare_if, true, false),
                    (false, true) => wide!(sf, compare_if, false, true),
                    (false, false) => wide!(sf, compare_if, false, false),
                };
                Op { run, b: from(rn), c: rm, n: table_of(cond), v: (nzcv as u64) << 28, ..NOTHING }
            }
            Inst::Data1 { sf, op, rd, rn } => {
                let run = match (op, sf) {
                    (Data1::Rbit, _) => wide!(sf, turn, BITS),
                    (Data1::Clz, _) => wide!(sf, turn, ZEROS_ABOVE),
                    (Data1::Rev64, _) | (Data1::Rev32, false) => wide!(sf, turn, BYTES),
                    _ => return None,
                };
                Op { run, a: to(rd), b: from(rn), ..NOTHING }
            }
            Inst::Data2 { sf, op: op @ (Data2::Udiv | Data2::Sdiv), rd, rn, rm } => {
                let run = if op == Data2::Sdiv { wide!(sf, divide, true) } else { wide!(sf, divide, false) };
                Op { run, a: to(rd), b: from(rn), c: from(rm), ..NOTHING }
            }
            Inst::MoveWide { sf, op, rd, imm, shift } => {
                let v = (imm as u64) << shift;
                let (run, v) = match op {
                    MoveWide::Movz => (wide!(sf, constant), v),
                    MoveWide::Movn => (wide!(sf, constant), !v),
                    MoveWide::Movk => (wide!(sf, keep), v),
                };
                Op { run, a: to(rd), b: from(rd), c: shift, v, ..NOTHING }
            }
            Inst::Adr { page, rd, offset } => {
                let base = if page { pc & !0xfff } else { pc };
                Op { run: constant::<true>, a: to(rd), v: base.wrapping_add(offset as u64), ..NOTHING }
            }
            Inst::Bitfield { sf, op, rd, rn, immr, imms } => {
                let width: u8 = if sf { 64 } else { 32 };
                let ones = |len: u8| if len == 64 { u64::MAX } else { (1 << len) - 1 };
                let goes_down = imms >= immr;
                let len = if goes_down { imms - immr + 1 } else { imms + 1 };
                let o = Op { a: to(rd), b: from(rn), v: ones(len), ..NOTHING };
                match op {
                    Bitfield::Ubfm if goes_down => Op { run: wide!(sf, field), c: immr, ..o },
                    Bitfield::Ubfm => Op { run: wide!(sf, field_up), c: width - immr, ..o },
                    Bitfield::Sbfm if goes_down => {
                        Op { run: wide!(sf, signed_field), c: 63 - imms, d: 64 - len, ..o }
                    }
                    Bitfield::Bfm => {
                        // The field from `n` on goes to `d`.
                        let (n, d) = if goes_down { (immr as u32, 0) } else { (0, width - immr) };
                        Op { run: wide!(sf, insert), b: from(rd), c: from(rn), d, n, ..o }
                    }
                    _ => return None,
                }
            }
            Inst::Select { sf, op, rd, rn, rm, cond } => {
                let run = match op {
                    Select::Csel => wide!(sf, choose),
                    Select::Csinc => wide!(sf, choose_plus),
                    Select::Csinv => wide!(sf, choose_not),
                    Select::Csneg => wide!(sf, choose_minus),
                };
                Op { run, a: to(rd), b: from(rn), c: from(rm), n: table_of(cond), ..NOTHING }
            }
            Inst::Data2 { sf, op: op @ (Data2::Lslv | Data2::Lsrv), rd, rn, rm } => {
                let run = if op == Data2::Lslv { wide!(sf, shift_left) } else { wide!(sf, shift_right) };
                Op { run, a: to(rd), b: from(rn), c: from(rm), ..NOTHING }
            }
            Inst::Data3 { sf, op, rd, rn, rm, ra } => {
                let run = match op {
                    Data3::Madd => wide!(sf, multiply_add),
                    Data3::Msub => wide!(sf, multiply_sub),
                    Data3::Smaddl => multiply_long::<true>,
                    Data3::Umaddl => multiply_long::<false>,
                    Data3::Smulh => multiply_high::<true>,
                    Data3::Umulh => multiply_high::<false>,
                    _ => return None,
                };
                Op { run, a: to(rd), b: from(rn), c: from(rm), d: from(ra), ..NOTHING }
            }
            Inst::LoadImm { size, op, rt, rn, imm, index } => {
                let run = match (op, index) {
                    (Access::Store, Index::Offset) => by_size!(size, store),
                    (Access::Store, Index::Pre) => by_size!(size, store_moved, true),
                    (Access::Store, Index::Post) => by_size!(size, store_moved, false),
                    (Access::Load, Index::Offset) => by_size!(size, load, ZEROS),
                    (Access::Load, Index::Pre) => by_size!(size, load_moved, true),
                    (Access::Load, Index::Post) => by_size!(size, load_moved, false),
                    (Access::LoadS64, Index::Offset) => by_size!(size, load, SIGN),
                    (Access::LoadS32, Index::Offset) => by_size!(size, load, SHORT_SIGN),
                    _ => return None,
                };
                let a = if op == Access::Store { from(rt) } else { to(rt) };
                Op { run, a, b: from_sp(rn), v: imm as i64 as u64, ..NOTHING }
            }
            Inst::LoadReg { size, op, rt, rn, rm, ext, amount } => {
                let run = match (op, ext) {
                    (Access::Store, Extend::Uxtx | Extend::Sxtx) => by_size!(size, store_indexed, WHOLE),
                    (Access::Store, Extend::Uxtw) => by_size!(size, store_indexed, LOW),
                    (Access::Store, Extend::Sxtw) => by_size!(size, store_indexed, LOW_SIGNED),
                    (Access::Load, Extend::Uxtx | Extend::Sxtx) => {
                        by_size!(size, load_indexed, ZEROS, WHOLE)
                    }
                    (Access::Load, Extend::Uxtw) => by_size!(size, load_indexed, ZEROS, LOW),
                    (Access::Load, Extend::Sxtw) => by_size!(size, load_indexed, ZEROS, LOW_SIGNED),
                    (Access::LoadS64, Extend::Uxtx | Extend::Sxtx) => {
                        by_size!(size, load_indexed, SIGN, WHOLE)
                    }
                    (Access::LoadS64, Extend::Uxtw) => by_size!(size, load_indexed, SIGN, LOW),
                    (Access::LoadS64, Extend::Sxtw) => by_size!(size, load_indexed, SIGN, LOW_SIGNED),
                    _ => return None,
                };
                let a = if op == Access::Store { from(rt) } else { to(rt) };
                Op { run, a, b: from_sp(rn), c: from(rm), d: amount, ..NOTHING }
            }
            Inst::LoadLit { size, signed, rt, offset } => {
                let run = if signed { by_size!(size, load, SIGN) } else { by_size!(size, load, ZEROS) };
                Op { run, a: to(rt), v: there(offset), ..NOTHING }
            }
            Inst::Pair { size: size @ (2 | 3), load, signed: false, rt, rt2, rn, imm, index } => {
                let run: Run = match (load, size) {
                    (true, 3) => load_pair::<3>,
                    (true, _) => load_pair::<2>,
                    (false, 3) => store_pair::<3>,
                    (false, _) => store_pair::<2>,
                };
                let n = change(index);
                let of = if load { to } else { from };
                Op { run, a: of(rt), b: from_sp(rn), c: of(rt2), n, v: imm as i64 as u64, ..NOTHING }
            }
            Inst::B { offset } => Op { run: go, v: there(offset), ..NOTHING },
            Inst::Bl { offset } => Op { run: go_and_link, v: there(offset), ..NOTHING },
            Inst::BCond { cond, offset } => Op { run: go_if, n: table_of(cond), v: there(offset), ..NOTHING },
            Inst::Cbz { sf, nonzero, rt, offset } => {
                let run = if nonzero { wide!(sf, go_if_zero, true) } else { wide!(sf, go_if_zero, false) };
                Op { run, b: from(rt), v: there(offset), ..NOTHING }
            }
            Inst::Tbz { nonzero, rt, bit, offset } => {
                let run: Run = if nonzero { go_if_bit::<true> } else { go_if_bit::<false> };
                Op { run, b: from(rt), c: bit, v: there(offset), ..NOTHING }
            }
            Inst::Br { rn } | Inst::Ret { rn } => Op { run: go_to_register, b: from(rn), ..NOTHING },
            Inst::Blr { rn } => Op { run: call_register, b: from(rn), ..NOTHING },
            Inst::Nop | Inst::Cache { op: Cache::Data, .. } => {
                Op { run: copy::<true>, a: LOST, b: 31, ..NOTHING }
            }
            _ => return None,
        })
    }
}
