//! The interpreter. It decodes DEX code in place and defines what is correct.

pub(crate) mod call;
pub(crate) mod frame;
pub(crate) mod handles;
pub(crate) mod slow;
pub(crate) mod unwind;
mod varhandles;

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering::*};

use crate::Env;
use crate::class::dexfile::Tables;
use crate::class::resolve::Call;
use crate::class::{Class, Kind, Method, VTABLE, flag};
use crate::mem::sys;
use crate::object::{ARRAY_LENGTH, Ref};
use frame::{CALLED, ENTRY, Frame, HEADER, Region};
use unwind::unwind;

/// Offset of the branch of a `packed-switch`, or 3 for the next instruction.
///
/// # Safety
/// `pc` is a checked `packed-switch`.
#[inline(always)]
unsafe fn packed_switch(pc: *const u16, value: i32) -> isize {
    // SAFETY: the code was checked, so the payload is complete.
    unsafe {
        let data = pc.offset(pc.add(1).cast::<i32>().read_unaligned() as isize);
        let (size, first) = (u32::from(*data.add(1)), data.add(2).cast::<i32>().read_unaligned());
        let i = value.wrapping_sub(first) as u32;
        if i < size { data.add(4).cast::<i32>().add(i as usize).read_unaligned() as isize } else { 3 }
    }
}

/// The same for a `sparse-switch`, whose keys are sorted.
///
/// # Safety
/// `pc` is a checked `sparse-switch`.
#[inline(always)]
unsafe fn sparse_switch(pc: *const u16, value: i32) -> isize {
    // SAFETY: as above.
    unsafe {
        let data = pc.offset(pc.add(1).cast::<i32>().read_unaligned() as isize);
        let size = usize::from(*data.add(1));
        let keys = data.add(2).cast::<i32>();
        let (mut low, mut high) = (0, size);
        while low < high {
            let middle = (low + high) / 2;
            let key = keys.add(middle).read_unaligned();
            if key == value {
                return keys.add(size + middle).read_unaligned() as isize;
            }
            if key < value { low = middle + 1 } else { high = middle }
        }
        3
    }
}

fn compare<T: PartialOrd>(a: T, b: T, unordered: i32) -> u32 {
    let r = if a > b {
        1
    } else if a == b {
        0
    } else if a < b {
        -1
    } else {
        unordered
    };
    r as u32
}

/// Runs the activation `entry` until it returns or throws. The result is raw, and an exception stays pending.
pub(crate) fn run(env: &Env, entry: *mut Frame) -> u64 {
    let mut out = 0;
    // The registers of the callers can hold references. The loop's own part of the stack starts below their copies.
    sys::with_registers(&mut |high| out = run_loop(env, entry, high));
    out
}

#[inline(never)]
fn run_loop(env: &Env, entry: *mut Frame, high: usize) -> u64 {
    let region = Region { low: sys::stack_pointer(), high, outer: env.region.get() };
    env.region.set(&region);
    let out = interpret(env, entry);
    env.region.set(region.outer);
    out
}

/// Part of `run_loop`, so its variables are in the region that the collector leaves out.
#[inline(always)]
fn interpret(env: &Env, entry: *mut Frame) -> u64 {
    let base = env.base;
    let mut frame = entry;
    let mut regs: *mut u32 = Frame::regs(frame);
    // SAFETY: `entry` is the youngest activation of this thread, made for a method with checked code.
    let (mut tables, mut pc): (*const Tables, *const u16) = unsafe { ((*frame).tables, (*frame).pc.get()) };
    // The result of the last call, or the exception that a handler gets.
    let mut ret: u64 = 0;

    // SAFETY: this holds for the whole loop. `Code::check` has made sure that `pc` stays on instructions of the method, that all
    // register operands are in the frame, and that all indexes are in their tables. References come from the heap, whose
    // objects start with their class. Fields and elements are accessed by the places that the linker gave them.
    unsafe {
        'resume: loop {
            let target: &'static Method = 'call: {
                'throw: {
                    let code = 'enter: {
                        macro_rules! r {
                            ($i:expr) => {
                                *regs.add($i as usize)
                            };
                        }
                        macro_rules! w {
                            ($i:expr) => {
                                regs.add($i as usize).cast::<u64>().read_unaligned()
                            };
                        }
                        macro_rules! set {
                            ($i:expr, $v:expr) => {
                                *regs.add($i as usize) = $v
                            };
                        }
                        macro_rules! set_w {
                            ($i:expr, $v:expr) => {
                                regs.add($i as usize).cast::<u64>().write_unaligned($v)
                            };
                        }
                        macro_rules! u {
                            ($i:expr) => {
                                *pc.add($i)
                            };
                        }
                        macro_rules! save {
                            () => {
                                (*frame).pc.set(pc)
                            };
                        }
                        macro_rules! next {
                            ($n:expr) => {{
                                pc = pc.add($n);
                                continue;
                            }};
                        }
                        // Runs code that can throw.
                        macro_rules! may {
                            ($e:expr) => {{
                                save!();
                                match $e {
                                    Ok(v) => v,
                                    Err(_) => break 'throw,
                                }
                            }};
                        }
                        macro_rules! throw {
                            ($e:expr) => {{
                                save!();
                                let _ = $e;
                                break 'throw;
                            }};
                        }
                        macro_rules! jump {
                            ($offset:expr) => {{
                                let offset = $offset as isize;
                                if offset <= 0 {
                                    if env.poll.load(Relaxed) != 0 {
                                        save!();
                                        env.stop_here();
                                        sys::clear_dead_stack();
                                        if !env.exception.get().is_null() {
                                            break 'throw;
                                        }
                                    }
                                    if env.uses_fuel() {
                                        // The look for code can stop for a collection.
                                        save!();
                                        let to = pc.offset(offset);
                                        let at = to.offset_from((*frame).method().insns.load(Relaxed)) as u32;
                                        if let Some(code) = env.note_loop((*frame).method(), at) {
                                            (*frame).pc.set(to);
                                            break 'enter code;
                                        }
                                    }
                                }
                                pc = pc.offset(offset);
                                continue;
                            }};
                        }
                        macro_rules! return_ {
                            ($v:expr) => {{
                                ret = $v;
                                let f = &*frame;
                                let is_entry = f.flags.get() & ENTRY != 0;
                                env.pop(frame);
                                if is_entry {
                                    return ret;
                                }
                                frame = f.prev;
                                regs = Frame::regs(frame);
                                tables = (*frame).tables;
                                pc = (*frame).pc.get().add(3);
                                continue;
                            }};
                        }
                        macro_rules! branch {
                            ($inst:ident, $test:expr) => {{
                                if $test {
                                    jump!(u!(1) as i16)
                                }
                                next!(2)
                            }};
                        }
                        macro_rules! heap {
                            ($o:expr, $off:expr) => {
                                base.add($o as usize + $off as usize)
                            };
                        }
                        // Checks an element access and gives the address of the element.
                        macro_rules! element {
                            ($shift:expr, $data:expr, $write:expr) => {{
                                let (array, i) = (r!(u!(1) & 0xff), r!(u!(1) >> 8));
                                if array == 0 || i >= *heap!(array, ARRAY_LENGTH).cast::<u32>() {
                                    throw!(env.throw_element(array, i, $write));
                                }
                                heap!(array, $data).add((i as usize) << $shift)
                            }};
                        }
                        macro_rules! aget {
                            ($inst:ident, $t:ty, $shift:expr) => {{
                                let p = element!($shift, 12, false);
                                set!($inst >> 8, p.cast::<$t>().read() as i32 as u32);
                                next!(2)
                            }};
                        }
                        // Stores a reference. Whoever reads it must see the object behind it complete: its class, its zeros, and
                        // what the constructor wrote to final fields. So everything before goes first.
                        macro_rules! publish {
                            ($p:expr, $v:expr) => {
                                AtomicU32::from_ptr($p.cast()).store($v, Release)
                            };
                        }
                        macro_rules! aput {
                            ($inst:ident, $t:ty, $shift:expr) => {{
                                let p = element!($shift, 12, true);
                                p.cast::<$t>().write(r!($inst >> 8) as $t);
                                next!(2)
                            }};
                        }
                        macro_rules! iget {
                            ($inst:ident, $t:ty) => {{
                                let object = r!($inst >> 12);
                                let at = (*tables).instance[u!(1) as usize].load(Relaxed);
                                let v = if at != 0 && object != 0 {
                                    heap!(object, at).cast::<$t>().read() as i32 as u32
                                } else {
                                    may!(env.get_field(u!(1).into(), object)) as u32
                                };
                                set!($inst >> 8 & 0xf, v);
                                next!(2)
                            }};
                        }
                        macro_rules! iput {
                            ($inst:ident, $t:ty) => {{
                                let object = r!($inst >> 12);
                                let v = r!($inst >> 8 & 0xf);
                                let at = (*tables).instance[u!(1) as usize].load(Relaxed);
                                if at != 0 && object != 0 {
                                    heap!(object, at).cast::<$t>().write(v as $t);
                                } else {
                                    may!(env.put_field(u!(1).into(), object, v.into()));
                                }
                                next!(2)
                            }};
                        }
                        macro_rules! sget {
                            ($inst:ident, $t:ty) => {{
                                let at = (*tables).statics[u!(1) as usize].load(Acquire);
                                let v = if at != 0 {
                                    base.add(at as usize).cast::<$t>().read() as i32 as u32
                                } else {
                                    may!(env.get_static(u!(1).into())) as u32
                                };
                                set!($inst >> 8, v);
                                next!(2)
                            }};
                        }
                        macro_rules! sput {
                            ($inst:ident, $t:ty) => {{
                                let v = r!($inst >> 8);
                                let at = (*tables).statics[u!(1) as usize].load(Acquire);
                                if at != 0 {
                                    base.add(at as usize).cast::<$t>().write(v as $t);
                                } else {
                                    may!(env.put_static(u!(1).into(), v.into()));
                                }
                                next!(2)
                            }};
                        }
                        // vA = op vB
                        macro_rules! unary {
                            ($inst:ident, $get:ident, $set:ident, |$v:ident| $e:expr) => {{
                                let $v = $get!($inst >> 12);
                                $set!($inst >> 8 & 0xf, $e);
                                next!(1)
                            }};
                        }
                        // vAA = vBB op vCC
                        macro_rules! binary {
                            ($inst:ident, $get:ident, $get2:ident, $set:ident, |$a:ident, $b:ident| $e:expr) => {{
                                let ($a, $b) = ($get!(u!(1) & 0xff), $get2!(u!(1) >> 8));
                                $set!($inst >> 8, $e);
                                next!(2)
                            }};
                        }
                        // vA = vA op vB
                        macro_rules! binary2 {
                            ($inst:ident, $get:ident, $get2:ident, $set:ident, |$a:ident, $b:ident| $e:expr) => {{
                                let ($a, $b) = ($get!($inst >> 8 & 0xf), $get2!($inst >> 12));
                                $set!($inst >> 8 & 0xf, $e);
                                next!(1)
                            }};
                        }
                        // vA = vB op literal of 16 bits
                        macro_rules! lit16 {
                            ($inst:ident, |$a:ident, $b:ident| $e:expr) => {{
                                let ($a, $b) = (r!($inst >> 12) as i32, i32::from(u!(1) as i16));
                                set!($inst >> 8 & 0xf, $e as u32);
                                next!(2)
                            }};
                        }
                        // vAA = vBB op literal of 8 bits
                        macro_rules! lit8 {
                            ($inst:ident, |$a:ident, $b:ident| $e:expr) => {{
                                let ($a, $b) = (r!(u!(1) & 0xff) as i32, i32::from(u!(1) as i16 >> 8));
                                set!($inst >> 8, $e as u32);
                                next!(2)
                            }};
                        }
                        macro_rules! div {
                            ($a:ident, $b:ident, $t:ty, $op:ident) => {{
                                if $b as $t == 0 {
                                    throw!(env.throw_division());
                                }
                                ($a as $t).$op($b as $t)
                            }};
                        }
                        macro_rules! f32_op { ($a:ident $op:tt $b:ident) => { (f32::from_bits($a) $op f32::from_bits($b)).to_bits() }; }
                        macro_rules! f64_op { ($a:ident $op:tt $b:ident) => { (f64::from_bits($a) $op f64::from_bits($b)).to_bits() }; }
                        // The method of an index, resolved for this kind of call.
                        macro_rules! method {
                            ($call:expr) => {{
                                let p = (*tables).methods[u!(1) as usize].load(Acquire);
                                if p.is_null() {
                                    may!(env.resolve_method((*frame).class(), u!(1).into(), $call))
                                } else {
                                    &*p.cast_const()
                                }
                            }};
                        }
                        macro_rules! wrong_kind {
                            ($call:expr) => {
                                throw!(env.resolve_method((*frame).class(), u!(1).into(), $call))
                            };
                        }
                        macro_rules! invoke_virtual {
                            ($this:expr) => {{
                                let m = method!(Call::Virtual);
                                let this = $this;
                                if this == 0 {
                                    throw!(env.throw_null_call(u!(1).into(), Call::Virtual));
                                }
                                let slot = m.vindex.load(Relaxed);
                                let class = heap!(this, 0).cast::<u32>().read();
                                if slot == u32::MAX {
                                    if m.is_static() {
                                        wrong_kind!(Call::Virtual);
                                    }
                                    break 'call m;
                                }
                                debug_assert!(slot < (*base.add(class as usize).cast::<Class>()).vtable_len);
                                let id = base
                                    .add(class as usize + VTABLE + slot as usize * 4)
                                    .cast::<u32>()
                                    .read();
                                break 'call &*base.add(id as usize).cast::<Method>();
                            }};
                        }
                        macro_rules! invoke_direct {
                            ($this:expr, $call:expr) => {{
                                let mut m = method!($call);
                                if m.is_static() {
                                    wrong_kind!($call);
                                }
                                if $this == 0 {
                                    throw!(env.throw_null_call(u!(1).into(), $call));
                                }
                                if $call == Call::Super {
                                    m = may!(env.select_super((*frame).class(), m));
                                } else if m.is_constructor() && m.class().flags & flag::STRING != 0 {
                                    may!(env.init_string(m, regs));
                                    next!(3)
                                }
                                break 'call m;
                            }};
                        }
                        macro_rules! invoke_static {
                            () => {{
                                let m = method!(Call::Static);
                                if !m.is_static() {
                                    wrong_kind!(Call::Static);
                                }
                                if !m.class().is_initialized() {
                                    may!(env.initialize(m.class_static()));
                                }
                                break 'call m;
                            }};
                        }
                        macro_rules! invoke_interface {
                            ($this:expr) => {{
                                let m = method!(Call::Interface);
                                let this = $this;
                                if this == 0 {
                                    throw!(env.throw_null_call(u!(1).into(), Call::Interface));
                                }
                                if m.is_static() {
                                    wrong_kind!(Call::Interface);
                                }
                                let class = env.class_of_static(Ref::from_offset(this));
                                break 'call may!(env.find_interface(class, m));
                            }};
                        }

                        loop {
                            let inst = *pc;
                            match inst as u8 {
                                0x00 => next!(1),
                                0x01 | 0x07 => {
                                    set!(inst >> 8 & 0xf, r!(inst >> 12));
                                    next!(1)
                                }
                                0x02 | 0x08 => {
                                    set!(inst >> 8, r!(u!(1)));
                                    next!(2)
                                }
                                0x03 | 0x09 => {
                                    set!(u!(1), r!(u!(2)));
                                    next!(3)
                                }
                                0x04 => {
                                    set_w!(inst >> 8 & 0xf, w!(inst >> 12));
                                    next!(1)
                                }
                                0x05 => {
                                    set_w!(inst >> 8, w!(u!(1)));
                                    next!(2)
                                }
                                0x06 => {
                                    set_w!(u!(1), w!(u!(2)));
                                    next!(3)
                                }
                                0x0a | 0x0c | 0x0d => {
                                    set!(inst >> 8, ret as u32);
                                    // `ret` can stay in a register of the processor for long, where the collector finds it.
                                    ret = 0;
                                    next!(1)
                                }
                                0x0b => {
                                    set_w!(inst >> 8, ret);
                                    ret = 0;
                                    next!(1)
                                }
                                0x0e => return_!(0),
                                0x0f | 0x11 => return_!(u64::from(r!(inst >> 8))),
                                0x10 => return_!(w!(inst >> 8)),
                                0x12 => {
                                    set!(inst >> 8 & 0xf, (inst as i16 >> 12) as i32 as u32);
                                    next!(1)
                                }
                                0x13 => {
                                    set!(inst >> 8, u!(1) as i16 as i32 as u32);
                                    next!(2)
                                }
                                0x14 => {
                                    set!(inst >> 8, pc.add(1).cast::<u32>().read_unaligned());
                                    next!(3)
                                }
                                0x15 => {
                                    set!(inst >> 8, u32::from(u!(1)) << 16);
                                    next!(2)
                                }
                                0x16 => {
                                    set_w!(inst >> 8, u!(1) as i16 as i64 as u64);
                                    next!(2)
                                }
                                0x17 => {
                                    set_w!(
                                        inst >> 8,
                                        i64::from(pc.add(1).cast::<i32>().read_unaligned()) as u64
                                    );
                                    next!(3)
                                }
                                0x18 => {
                                    set_w!(inst >> 8, pc.add(1).cast::<u64>().read_unaligned());
                                    next!(5)
                                }
                                0x19 => {
                                    set_w!(inst >> 8, u64::from(u!(1)) << 48);
                                    next!(2)
                                }
                                op @ (0x1a | 0x1b) => {
                                    let long = op == 0x1b;
                                    let i = if long {
                                        pc.add(1).cast::<u32>().read_unaligned()
                                    } else {
                                        u!(1).into()
                                    };
                                    let mut s =
                                        (*(*tables).strings.load(Relaxed).add(i as usize)).load(Acquire);
                                    if s == 0 {
                                        s = may!(env.resolve_string(slow::file_of((*frame).class()), i))
                                            .offset();
                                    }
                                    set!(inst >> 8, s);
                                    next!(2 + usize::from(long))
                                }
                                0x1c => {
                                    let c = may!(env.resolve_type((*frame).class(), u!(1).into()));
                                    set!(inst >> 8, c.object().offset());
                                    next!(2)
                                }
                                0x1d => {
                                    let o = r!(inst >> 8);
                                    if o == 0 {
                                        throw!(env.throw_null(
                                            "Attempt to do a synchronize operation on a null object"
                                        ));
                                    }
                                    save!();
                                    env.monitor_enter(Ref::from_offset(o));
                                    next!(1)
                                }
                                0x1e => {
                                    let o = r!(inst >> 8);
                                    if o == 0 {
                                        throw!(env.throw_null(
                                            "Attempt to do a synchronize operation on a null object"
                                        ));
                                    }
                                    may!(env.monitor_exit(Ref::from_offset(o)));
                                    next!(1)
                                }
                                0x1f => {
                                    let o = r!(inst >> 8);
                                    if o != 0 {
                                        let c = (*tables).types[u!(1) as usize].load(Acquire).cast_const();
                                        if c.is_null() || (*c).id != heap!(o, 0).cast::<u32>().read() {
                                            may!(env.check_cast(u!(1).into(), o));
                                        }
                                    }
                                    next!(2)
                                }
                                0x20 => {
                                    let o = r!(inst >> 12);
                                    let c = (*tables).types[u!(1) as usize].load(Acquire).cast_const();
                                    let is = if o == 0 && !c.is_null() {
                                        false
                                    } else if !c.is_null() && (*c).id == heap!(o, 0).cast::<u32>().read() {
                                        true
                                    } else if o == 0 {
                                        may!(env.resolve_type((*frame).class(), u!(1).into()));
                                        false
                                    } else {
                                        may!(env.instance_of(u!(1).into(), o))
                                    };
                                    set!(inst >> 8 & 0xf, is.into());
                                    next!(2)
                                }
                                0x21 => {
                                    let a = r!(inst >> 12);
                                    if a == 0 {
                                        throw!(env.throw_null("Attempt to get length of null array"));
                                    }
                                    set!(inst >> 8 & 0xf, heap!(a, ARRAY_LENGTH).cast::<u32>().read());
                                    next!(1)
                                }
                                0x22 => {
                                    let c = (*tables).types[u!(1) as usize].load(Acquire).cast_const();
                                    let size = if c.is_null() { 0 } else { (*c).quick_size.load(Acquire) };
                                    let o = if size == 0 {
                                        may!(env.new_instance(u!(1).into()))
                                    } else {
                                        save!();
                                        match env.alloc_words(size) {
                                            Some(p) => {
                                                heap!(p, 0).cast::<u32>().write((*c).id);
                                                p
                                            }
                                            None => throw!(env.throw_no_memory(size as usize)),
                                        }
                                    };
                                    set!(inst >> 8, o);
                                    next!(2)
                                }
                                0x23 => {
                                    let len = r!(inst >> 12) as i32;
                                    let c = (*tables).types[u!(1) as usize].load(Acquire).cast_const();
                                    let a = if c.is_null() {
                                        may!(env.new_array_of(u!(1).into(), len))
                                    } else {
                                        may!(env.alloc_array(&*c, len)).offset()
                                    };
                                    set!(inst >> 8 & 0xf, a);
                                    next!(2)
                                }
                                0x24 | 0x25 => {
                                    ret = may!(env.filled_array(regs)).into();
                                    next!(3)
                                }
                                0x26 => {
                                    may!(env.fill_array(r!(inst >> 8)));
                                    next!(3)
                                }
                                0x27 => throw!(env.throw_value(r!(inst >> 8))),
                                0x28 => jump!(inst as i16 >> 8),
                                0x29 => jump!(u!(1) as i16),
                                0x2a => jump!(pc.add(1).cast::<i32>().read_unaligned()),
                                0x2b => jump!(packed_switch(pc, r!(inst >> 8) as i32)),
                                0x2c => jump!(sparse_switch(pc, r!(inst >> 8) as i32)),
                                0x2d => binary!(inst, r, r, set, |a, b| compare(
                                    f32::from_bits(a),
                                    f32::from_bits(b),
                                    -1
                                )),
                                0x2e => binary!(inst, r, r, set, |a, b| compare(
                                    f32::from_bits(a),
                                    f32::from_bits(b),
                                    1
                                )),
                                0x2f => binary!(inst, w, w, set, |a, b| compare(
                                    f64::from_bits(a),
                                    f64::from_bits(b),
                                    -1
                                )),
                                0x30 => binary!(inst, w, w, set, |a, b| compare(
                                    f64::from_bits(a),
                                    f64::from_bits(b),
                                    1
                                )),
                                0x31 => {
                                    binary!(inst, w, w, set, |a, b| (a as i64).cmp(&(b as i64)) as i32 as u32)
                                }
                                0x32 => branch!(inst, r!(inst >> 8 & 0xf) == r!(inst >> 12)),
                                0x33 => branch!(inst, r!(inst >> 8 & 0xf) != r!(inst >> 12)),
                                0x34 => branch!(inst, (r!(inst >> 8 & 0xf) as i32) < r!(inst >> 12) as i32),
                                0x35 => branch!(inst, r!(inst >> 8 & 0xf) as i32 >= r!(inst >> 12) as i32),
                                0x36 => branch!(inst, r!(inst >> 8 & 0xf) as i32 > r!(inst >> 12) as i32),
                                0x37 => branch!(inst, r!(inst >> 8 & 0xf) as i32 <= r!(inst >> 12) as i32),
                                0x38 => branch!(inst, r!(inst >> 8) == 0),
                                0x39 => branch!(inst, r!(inst >> 8) != 0),
                                0x3a => branch!(inst, (r!(inst >> 8) as i32) < 0),
                                0x3b => branch!(inst, r!(inst >> 8) as i32 >= 0),
                                0x3c => branch!(inst, r!(inst >> 8) as i32 > 0),
                                0x3d => branch!(inst, r!(inst >> 8) as i32 <= 0),
                                0x44 | 0x46 => aget!(inst, u32, 2),
                                0x45 => {
                                    let p = element!(3, 16, false);
                                    set_w!(inst >> 8, p.cast::<u64>().read());
                                    next!(2)
                                }
                                0x47 | 0x48 => aget!(inst, i8, 0),
                                0x49 => aget!(inst, u16, 1),
                                0x4a => aget!(inst, i16, 1),
                                0x4b => aput!(inst, u32, 2),
                                0x4c => {
                                    let p = element!(3, 16, true);
                                    p.cast::<u64>().write(w!(inst >> 8));
                                    next!(2)
                                }
                                0x4d => {
                                    let p = element!(2, 12, true);
                                    let v = r!(inst >> 8);
                                    if v != 0 {
                                        let array = r!(u!(1) & 0xff);
                                        let of = env.class_of_static(Ref::from_offset(array)).element();
                                        let is = env.class_of_static(Ref::from_offset(v));
                                        if !of.is_some_and(|c| c.id == is.id || is.is_subclass_of(c)) {
                                            throw!(env.throw_store(v, array));
                                        }
                                    }
                                    publish!(p, v);
                                    next!(2)
                                }
                                0x4e | 0x4f => aput!(inst, u8, 0),
                                0x50 | 0x51 => aput!(inst, u16, 1),
                                0x52 | 0x54 => iget!(inst, u32),
                                0x53 => {
                                    let object = r!(inst >> 12);
                                    let at = (*tables).instance[u!(1) as usize].load(Relaxed);
                                    let v = if at != 0 && object != 0 {
                                        heap!(object, at).cast::<u64>().read()
                                    } else {
                                        may!(env.get_field(u!(1).into(), object))
                                    };
                                    set_w!(inst >> 8 & 0xf, v);
                                    next!(2)
                                }
                                0x55 | 0x56 => iget!(inst, i8),
                                0x57 => iget!(inst, u16),
                                0x58 => iget!(inst, i16),
                                0x59 => iput!(inst, u32),
                                0x5b => {
                                    let object = r!(inst >> 12);
                                    let v = r!(inst >> 8 & 0xf);
                                    let at = (*tables).instance[u!(1) as usize].load(Relaxed);
                                    if at != 0 && object != 0 {
                                        publish!(heap!(object, at), v);
                                    } else {
                                        may!(env.put_field(u!(1).into(), object, v.into()));
                                    }
                                    next!(2)
                                }
                                0x5a => {
                                    let object = r!(inst >> 12);
                                    let v = w!(inst >> 8 & 0xf);
                                    let at = (*tables).instance[u!(1) as usize].load(Relaxed);
                                    if at != 0 && object != 0 {
                                        heap!(object, at).cast::<u64>().write(v);
                                    } else {
                                        may!(env.put_field(u!(1).into(), object, v));
                                    }
                                    next!(2)
                                }
                                0x5c | 0x5d => iput!(inst, u8),
                                0x5e | 0x5f => iput!(inst, u16),
                                0x60 | 0x62 => sget!(inst, u32),
                                0x61 => {
                                    let at = (*tables).statics[u!(1) as usize].load(Acquire);
                                    let v = if at != 0 {
                                        base.add(at as usize).cast::<u64>().read()
                                    } else {
                                        may!(env.get_static(u!(1).into()))
                                    };
                                    set_w!(inst >> 8, v);
                                    next!(2)
                                }
                                0x63 | 0x64 => sget!(inst, i8),
                                0x65 => sget!(inst, u16),
                                0x66 => sget!(inst, i16),
                                0x67 => sput!(inst, u32),
                                0x69 => {
                                    let v = r!(inst >> 8);
                                    let at = (*tables).statics[u!(1) as usize].load(Acquire);
                                    if at != 0 {
                                        publish!(base.add(at as usize), v);
                                    } else {
                                        may!(env.put_static(u!(1).into(), v.into()));
                                    }
                                    next!(2)
                                }
                                0x68 => {
                                    let v = w!(inst >> 8);
                                    let at = (*tables).statics[u!(1) as usize].load(Acquire);
                                    if at != 0 {
                                        base.add(at as usize).cast::<u64>().write(v);
                                    } else {
                                        may!(env.put_static(u!(1).into(), v));
                                    }
                                    next!(2)
                                }
                                0x6a | 0x6b => sput!(inst, u8),
                                0x6c | 0x6d => sput!(inst, u16),
                                0x6e => invoke_virtual!(r!(u!(2) & 0xf)),
                                0x6f => invoke_direct!(r!(u!(2) & 0xf), Call::Super),
                                0x70 => invoke_direct!(r!(u!(2) & 0xf), Call::Direct),
                                0x71 | 0x77 => invoke_static!(),
                                0x72 => invoke_interface!(r!(u!(2) & 0xf)),
                                0x74 => invoke_virtual!(r!(u!(2))),
                                0x75 => invoke_direct!(r!(u!(2)), Call::Super),
                                0x76 => invoke_direct!(r!(u!(2)), Call::Direct),
                                0x78 => invoke_interface!(r!(u!(2))),
                                0x7b => unary!(inst, r, set, |v| (v as i32).wrapping_neg() as u32),
                                0x7c => unary!(inst, r, set, |v| !v),
                                0x7d => unary!(inst, w, set_w, |v| (v as i64).wrapping_neg() as u64),
                                0x7e => unary!(inst, w, set_w, |v| !v),
                                0x7f => unary!(inst, r, set, |v| v ^ 0x8000_0000),
                                0x80 => unary!(inst, w, set_w, |v| v ^ 0x8000_0000_0000_0000),
                                0x81 => unary!(inst, r, set_w, |v| i64::from(v as i32) as u64),
                                0x82 => unary!(inst, r, set, |v| (v as i32 as f32).to_bits()),
                                0x83 => unary!(inst, r, set_w, |v| f64::from(v as i32).to_bits()),
                                0x84 => unary!(inst, w, set, |v| v as u32),
                                0x85 => unary!(inst, w, set, |v| (v as i64 as f32).to_bits()),
                                0x86 => unary!(inst, w, set_w, |v| (v as i64 as f64).to_bits()),
                                0x87 => unary!(inst, r, set, |v| f32::from_bits(v) as i32 as u32),
                                0x88 => unary!(inst, r, set_w, |v| f32::from_bits(v) as i64 as u64),
                                0x89 => unary!(inst, r, set_w, |v| f64::from(f32::from_bits(v)).to_bits()),
                                0x8a => unary!(inst, w, set, |v| f64::from_bits(v) as i32 as u32),
                                0x8b => unary!(inst, w, set_w, |v| f64::from_bits(v) as i64 as u64),
                                0x8c => unary!(inst, w, set, |v| (f64::from_bits(v) as f32).to_bits()),
                                0x8d => unary!(inst, r, set, |v| v as i8 as i32 as u32),
                                0x8e => unary!(inst, r, set, |v| u32::from(v as u16)),
                                0x8f => unary!(inst, r, set, |v| v as i16 as i32 as u32),
                                0x90 => binary!(inst, r, r, set, |a, b| a.wrapping_add(b)),
                                0x91 => binary!(inst, r, r, set, |a, b| a.wrapping_sub(b)),
                                0x92 => binary!(inst, r, r, set, |a, b| a.wrapping_mul(b)),
                                0x93 => binary!(inst, r, r, set, |a, b| div!(a, b, i32, wrapping_div) as u32),
                                0x94 => binary!(inst, r, r, set, |a, b| div!(a, b, i32, wrapping_rem) as u32),
                                0x95 => binary!(inst, r, r, set, |a, b| a & b),
                                0x96 => binary!(inst, r, r, set, |a, b| a | b),
                                0x97 => binary!(inst, r, r, set, |a, b| a ^ b),
                                0x98 => binary!(inst, r, r, set, |a, b| a.wrapping_shl(b)),
                                0x99 => binary!(inst, r, r, set, |a, b| (a as i32).wrapping_shr(b) as u32),
                                0x9a => binary!(inst, r, r, set, |a, b| a.wrapping_shr(b)),
                                0x9b => binary!(inst, w, w, set_w, |a, b| a.wrapping_add(b)),
                                0x9c => binary!(inst, w, w, set_w, |a, b| a.wrapping_sub(b)),
                                0x9d => binary!(inst, w, w, set_w, |a, b| a.wrapping_mul(b)),
                                0x9e => {
                                    binary!(inst, w, w, set_w, |a, b| div!(a, b, i64, wrapping_div) as u64)
                                }
                                0x9f => {
                                    binary!(inst, w, w, set_w, |a, b| div!(a, b, i64, wrapping_rem) as u64)
                                }
                                0xa0 => binary!(inst, w, w, set_w, |a, b| a & b),
                                0xa1 => binary!(inst, w, w, set_w, |a, b| a | b),
                                0xa2 => binary!(inst, w, w, set_w, |a, b| a ^ b),
                                0xa3 => binary!(inst, w, r, set_w, |a, b| a.wrapping_shl(b)),
                                0xa4 => binary!(inst, w, r, set_w, |a, b| (a as i64).wrapping_shr(b) as u64),
                                0xa5 => binary!(inst, w, r, set_w, |a, b| a.wrapping_shr(b)),
                                0xa6 => binary!(inst, r, r, set, |a, b| f32_op!(a + b)),
                                0xa7 => binary!(inst, r, r, set, |a, b| f32_op!(a - b)),
                                0xa8 => binary!(inst, r, r, set, |a, b| f32_op!(a * b)),
                                0xa9 => binary!(inst, r, r, set, |a, b| f32_op!(a / b)),
                                0xaa => binary!(inst, r, r, set, |a, b| f32_op!(a % b)),
                                0xab => binary!(inst, w, w, set_w, |a, b| f64_op!(a + b)),
                                0xac => binary!(inst, w, w, set_w, |a, b| f64_op!(a - b)),
                                0xad => binary!(inst, w, w, set_w, |a, b| f64_op!(a * b)),
                                0xae => binary!(inst, w, w, set_w, |a, b| f64_op!(a / b)),
                                0xaf => binary!(inst, w, w, set_w, |a, b| f64_op!(a % b)),
                                0xb0 => binary2!(inst, r, r, set, |a, b| a.wrapping_add(b)),
                                0xb1 => binary2!(inst, r, r, set, |a, b| a.wrapping_sub(b)),
                                0xb2 => binary2!(inst, r, r, set, |a, b| a.wrapping_mul(b)),
                                0xb3 => {
                                    binary2!(inst, r, r, set, |a, b| div!(a, b, i32, wrapping_div) as u32)
                                }
                                0xb4 => {
                                    binary2!(inst, r, r, set, |a, b| div!(a, b, i32, wrapping_rem) as u32)
                                }
                                0xb5 => binary2!(inst, r, r, set, |a, b| a & b),
                                0xb6 => binary2!(inst, r, r, set, |a, b| a | b),
                                0xb7 => binary2!(inst, r, r, set, |a, b| a ^ b),
                                0xb8 => binary2!(inst, r, r, set, |a, b| a.wrapping_shl(b)),
                                0xb9 => binary2!(inst, r, r, set, |a, b| (a as i32).wrapping_shr(b) as u32),
                                0xba => binary2!(inst, r, r, set, |a, b| a.wrapping_shr(b)),
                                0xbb => binary2!(inst, w, w, set_w, |a, b| a.wrapping_add(b)),
                                0xbc => binary2!(inst, w, w, set_w, |a, b| a.wrapping_sub(b)),
                                0xbd => binary2!(inst, w, w, set_w, |a, b| a.wrapping_mul(b)),
                                0xbe => {
                                    binary2!(inst, w, w, set_w, |a, b| div!(a, b, i64, wrapping_div) as u64)
                                }
                                0xbf => {
                                    binary2!(inst, w, w, set_w, |a, b| div!(a, b, i64, wrapping_rem) as u64)
                                }
                                0xc0 => binary2!(inst, w, w, set_w, |a, b| a & b),
                                0xc1 => binary2!(inst, w, w, set_w, |a, b| a | b),
                                0xc2 => binary2!(inst, w, w, set_w, |a, b| a ^ b),
                                0xc3 => binary2!(inst, w, r, set_w, |a, b| a.wrapping_shl(b)),
                                0xc4 => binary2!(inst, w, r, set_w, |a, b| (a as i64).wrapping_shr(b) as u64),
                                0xc5 => binary2!(inst, w, r, set_w, |a, b| a.wrapping_shr(b)),
                                0xc6 => binary2!(inst, r, r, set, |a, b| f32_op!(a + b)),
                                0xc7 => binary2!(inst, r, r, set, |a, b| f32_op!(a - b)),
                                0xc8 => binary2!(inst, r, r, set, |a, b| f32_op!(a * b)),
                                0xc9 => binary2!(inst, r, r, set, |a, b| f32_op!(a / b)),
                                0xca => binary2!(inst, r, r, set, |a, b| f32_op!(a % b)),
                                0xcb => binary2!(inst, w, w, set_w, |a, b| f64_op!(a + b)),
                                0xcc => binary2!(inst, w, w, set_w, |a, b| f64_op!(a - b)),
                                0xcd => binary2!(inst, w, w, set_w, |a, b| f64_op!(a * b)),
                                0xce => binary2!(inst, w, w, set_w, |a, b| f64_op!(a / b)),
                                0xcf => binary2!(inst, w, w, set_w, |a, b| f64_op!(a % b)),
                                0xd0 => lit16!(inst, |a, b| a.wrapping_add(b)),
                                0xd1 => lit16!(inst, |a, b| b.wrapping_sub(a)),
                                0xd2 => lit16!(inst, |a, b| a.wrapping_mul(b)),
                                0xd3 => lit16!(inst, |a, b| div!(a, b, i32, wrapping_div)),
                                0xd4 => lit16!(inst, |a, b| div!(a, b, i32, wrapping_rem)),
                                0xd5 => lit16!(inst, |a, b| a & b),
                                0xd6 => lit16!(inst, |a, b| a | b),
                                0xd7 => lit16!(inst, |a, b| a ^ b),
                                0xd8 => lit8!(inst, |a, b| a.wrapping_add(b)),
                                0xd9 => lit8!(inst, |a, b| b.wrapping_sub(a)),
                                0xda => lit8!(inst, |a, b| a.wrapping_mul(b)),
                                0xdb => lit8!(inst, |a, b| div!(a, b, i32, wrapping_div)),
                                0xdc => lit8!(inst, |a, b| div!(a, b, i32, wrapping_rem)),
                                0xdd => lit8!(inst, |a, b| a & b),
                                0xde => lit8!(inst, |a, b| a | b),
                                0xdf => lit8!(inst, |a, b| a ^ b),
                                0xe0 => lit8!(inst, |a, b| a.wrapping_shl(b as u32)),
                                0xe1 => lit8!(inst, |a, b| a.wrapping_shr(b as u32)),
                                0xe2 => lit8!(inst, |a, b| (a as u32).wrapping_shr(b as u32)),
                                0xfa | 0xfb => {
                                    ret = may!(env.dynamic(regs));
                                    next!(4)
                                }
                                0xfc | 0xfd => {
                                    ret = may!(env.dynamic(regs));
                                    next!(3)
                                }
                                0xfe | 0xff => {
                                    set!(inst >> 8, may!(env.dynamic(regs)) as u32);
                                    next!(2)
                                }
                                0x3e..=0x43 | 0x73 | 0x79 | 0x7a | 0xe3..=0xf9 => {
                                    throw!(env.throw("java/lang/VerifyError", "unknown instruction"))
                                }
                            }
                        }
                    };
                    // Machine code finishes the activation, and has looked for a handler if there is an exception.
                    ret = env.run_loop(frame, code);
                    let f = &*frame;
                    env.pop(frame);
                    if f.flags.get() & ENTRY != 0 {
                        return ret;
                    }
                    frame = f.prev;
                    regs = Frame::regs(frame);
                    tables = (*frame).tables;
                    if !env.exception.get().is_null() {
                        break 'throw;
                    }
                    pc = (*frame).pc.get().add(3);
                    continue 'resume;
                }
                match unwind(env, frame) {
                    Some((f, handler, exception)) => {
                        (frame, pc, ret) = (f, handler, exception.offset().into());
                        regs = Frame::regs(frame);
                        tables = (*frame).tables;
                        continue 'resume;
                    }
                    None => return 0,
                }
            };

            // A call: `pc` is still at the instruction, whose operands are the arguments.
            (*frame).pc.set(pc);
            macro_rules! unwind {
                () => {{
                    match unwind(env, frame) {
                        Some((f, handler, exception)) => {
                            (frame, pc, ret) = (f, handler, exception.offset().into());
                            regs = Frame::regs(frame);
                            tables = (*frame).tables;
                            continue 'resume;
                        }
                        None => return 0,
                    }
                }};
            }
            let mut kind = target.kind();
            if kind == Kind::Slow as u8 || kind == Kind::Abstract as u8 {
                if env.prepare(target).is_err() {
                    unwind!()
                }
                kind = target.kind();
            }
            if kind != Kind::Native as u8 && kind != Kind::Compiled as u8 && env.uses_fuel() {
                env.note_call(target);
                kind = target.kind();
            }
            let ins = usize::from(target.ins);
            let count = if kind == Kind::Native as u8 || kind == Kind::Compiled as u8 {
                ins
            } else {
                target.registers.load(Relaxed).into()
            };
            let callee = env.top.get().cast::<Frame>();
            let new_regs = Frame::regs(callee);
            let end = new_regs.wrapping_add((count + 1) & !1);
            if end > env.limit.get() {
                let _ = env.throw_stack_overflow();
                unwind!()
            }
            let args = new_regs.add(count - ins);
            let inst = *pc;
            let is_range = inst as u8 >= 0x74;
            let given = if is_range { inst >> 8 } else { inst >> 12 };
            if usize::from(given) != ins {
                let _ = env.throw("java/lang/VerifyError", "call with a wrong number of arguments");
                unwind!()
            }
            let list = *pc.add(2);
            if is_range {
                std::ptr::copy_nonoverlapping(regs.add(list.into()), args, ins);
            } else {
                let copy = |i: usize, r: u16| *args.add(i) = *regs.add((r & 0xf).into());
                if ins > 0 {
                    copy(0, list);
                    if ins > 1 {
                        copy(1, list >> 4);
                        if ins > 2 {
                            copy(2, list >> 8);
                            if ins > 3 {
                                copy(3, list >> 12);
                                if ins > 4 {
                                    copy(4, inst >> 8);
                                }
                            }
                        }
                    }
                }
            }
            if kind == Kind::Compiled as u8 {
                // The code takes the words first, and then nobody needs them.
                let flags = &(*frame).flags;
                flags.set(flags.get() | CALLED);
                ret = env.run_compiled(target, args);
                flags.set(flags.get() & !CALLED);
                if !env.exception.get().is_null() {
                    unwind!()
                }
                pc = pc.add(3);
                continue 'resume;
            }
            callee.write(Frame {
                prev: frame,
                method: target,
                pc: Cell::new(target.insns.load(Relaxed)),
                tables: target.tables.load(Relaxed),
                flags: Cell::new(0),
                lock: Cell::new(Ref::NULL),
            });
            env.frame.set(callee);
            env.top.set(end);
            if kind == Kind::Native as u8 {
                ret = env.run_native(callee);
                if !env.exception.get().is_null() {
                    unwind!()
                }
                if env.poll.load(Relaxed) != 0 {
                    env.held.set(ret);
                    env.stop_here();
                    sys::clear_dead_stack();
                    env.held.set(0);
                    if !env.exception.get().is_null() {
                        unwind!()
                    }
                }
                pc = pc.add(3);
                continue 'resume;
            }
            // Old contents of the stack would keep dead objects alive.
            for i in 0..count - ins {
                *new_regs.add(i) = 0;
            }
            frame = callee;
            regs = new_regs;
            pc = target.insns.load(Relaxed);
            tables = target.tables.load(Relaxed);
            if env.poll.load(Relaxed) != 0 {
                (*frame).pc.set(pc);
                env.stop_here();
                if !env.exception.get().is_null() {
                    unwind!()
                }
            }
        }
    }
}

const _: () = assert!(HEADER.is_multiple_of(2), "registers must start at a multiple of 8 bytes");
