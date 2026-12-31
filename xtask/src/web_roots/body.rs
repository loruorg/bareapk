//! Writes a function again with the code that puts its values on the stack in linear memory.

use wasmparser::{FuncType, ValType};

use super::flow::{Flow, Kind};
use super::{Failed, number};

pub(super) struct New {
    pub code: Vec<u8>,
    /// Places that write one value.
    pub stores: usize,
}

/// A loop runs its code about so many times.
const ROUNDS: u64 = 8;

mod code {
    pub const BLOCK: u8 = 0x02;
    pub const END: u8 = 0x0b;
    pub const LOCAL_GET: u8 = 0x20;
    pub const LOCAL_SET: u8 = 0x21;
    pub const LOCAL_TEE: u8 = 0x22;
    pub const GLOBAL_GET: u8 = 0x23;
    pub const GLOBAL_SET: u8 = 0x24;
    pub const I32_STORE: u8 = 0x36;
    pub const I64_STORE: u8 = 0x37;
    pub const I32_CONST: u8 = 0x41;
    pub const I32_ADD: u8 = 0x6a;
    pub const VECTOR: u8 = 0xfd;
    pub const V128_STORE: u64 = 11;
    pub const NO_TYPE: u8 = 0x40;
}

struct Writer {
    out: Vec<u8>,
    /// The local variable with the place of this function's values.
    place: u32,
    stack_pointer: u32,
    stores: usize,
}

impl Writer {
    fn op(&mut self, code: u8, number: u32) {
        self.out.push(code);
        unsigned(&mut self.out, number.into());
    }

    /// Writes the value of a local variable to the stack.
    fn store(&mut self, local: u32, ty: ValType, offset: u32) {
        self.op(code::LOCAL_GET, self.place);
        self.op(code::LOCAL_GET, local);
        let align = match ty {
            ValType::I32 => {
                self.out.push(code::I32_STORE);
                2
            }
            ValType::I64 => {
                self.out.push(code::I64_STORE);
                3
            }
            _ => {
                self.out.push(code::VECTOR);
                unsigned(&mut self.out, code::V128_STORE);
                4
            }
        };
        unsigned(&mut self.out, align);
        unsigned(&mut self.out, offset.into());
        self.stores += 1;
    }

    /// Moves the stack pointer to `by` bytes from the place of the values.
    fn leave(&mut self, by: u32) {
        self.op(code::LOCAL_GET, self.place);
        self.out.push(code::I32_CONST);
        signed(&mut self.out, by.into());
        self.out.push(code::I32_ADD);
        self.op(code::GLOBAL_SET, self.stack_pointer);
    }
}

/// The new body. None if nothing has to be kept.
pub(super) fn write(
    raw: &[u8],
    flow: &Flow,
    ty: &FuncType,
    types: &[FuncType],
    stack_pointer: u32,
) -> Result<Option<New>, Failed> {
    if flow.saves.is_empty() && flow.needs.iter().all(|(_, all)| all.is_empty()) {
        return Ok(None);
    }
    let plan = Plan::new(flow, ty.params().len());
    let place = flow.locals.len() as u32;
    let mut w = Writer { out: Vec::with_capacity(raw.len() * 2), place, stack_pointer, stores: 0 };
    let (groups, begin) = number(raw, 0).ok_or("a function without local variables")?;
    let first = flow.ops[0].at;
    unsigned(&mut w.out, (groups + 1 + plan.spare.len()) as u64);
    w.out.extend_from_slice(&raw[begin..first]);
    w.out.extend([1, type_code(ValType::I32)]);
    for (ty, count) in &plan.spare {
        unsigned(&mut w.out, u64::from(*count));
        w.out.push(type_code(*ty));
    }

    w.op(code::GLOBAL_GET, stack_pointer);
    w.out.push(code::I32_CONST);
    signed(&mut w.out, -i64::from(plan.size));
    w.out.push(code::I32_ADD);
    w.op(code::LOCAL_TEE, place);
    w.op(code::GLOBAL_SET, stack_pointer);
    for x in (0..ty.params().len()).filter(|x| plan.at_change[*x]) {
        w.store(x as u32, flow.locals[x], plan.offsets[x]);
    }
    // Jumps to the end of the function end here, so the code behind this block always runs.
    w.out.push(code::BLOCK);
    match ty.results() {
        [] => w.out.push(code::NO_TYPE),
        [one] => w.out.push(type_code(*one)),
        all => {
            let same = types.iter().position(|t| t.params().is_empty() && t.results() == all);
            signed(&mut w.out, same.ok_or("a function has several results")? as i64);
        }
    }

    let (mut saves, mut needs) = (flow.saves.iter().peekable(), flow.needs.iter().peekable());
    // Local variables whose value is on the stack already, since the last jump.
    let mut known = vec![false; flow.locals.len()];
    let last = flow.ops.len() - 1;
    for (i, op) in flow.ops.iter().enumerate() {
        if flow.starts[i] {
            known.fill(false);
        }
        while let Some(save) = saves.next_if(|s| s.op == i) {
            let (mut spare, mut taken, mut rest) = (plan.first_spare(place + 1), Vec::new(), Vec::new());
            for ty in save.taken.iter().rev() {
                let x = spare.take(*ty);
                w.op(code::LOCAL_SET, x);
                taken.push(x);
            }
            for waiting in save.rest.iter().rev() {
                let x = spare.take(waiting.ty);
                w.op(code::LOCAL_SET, x);
                rest.push((x, waiting));
            }
            for (x, waiting) in rest.into_iter().rev() {
                if waiting.can_refer {
                    w.store(x, waiting.ty, plan.operands + waiting.at * 16);
                }
                w.op(code::LOCAL_GET, x);
            }
            taken.into_iter().rev().for_each(|x| w.op(code::LOCAL_GET, x));
        }
        while let Some((_, all)) = needs.next_if(|(at, _)| *at == i) {
            for x in all.iter().map(|x| *x as usize) {
                if !plan.at_change[x] && !std::mem::replace(&mut known[x], true) {
                    w.store(x as u32, flow.locals[x], plan.offsets[x]);
                }
            }
        }
        if op.kind == Kind::Leave {
            w.leave(plan.size);
        }
        let end = flow.ops.get(i + 1).map_or(raw.len(), |next| next.at);
        w.out.extend_from_slice(&raw[op.at..end]);
        if let Kind::Set(x) = op.kind {
            let x = x as usize;
            known[x] = false;
            if plan.at_change[x] {
                w.store(x as u32, flow.locals[x], plan.offsets[x]);
            }
        }
        if i == last {
            w.leave(plan.size);
            w.out.push(code::END);
        }
    }
    Ok(Some(New { code: w.out, stores: w.stores }))
}

/// Where the values go, and when they are written.
struct Plan {
    /// For each local variable. Those that no call needs have none.
    offsets: Vec<u32>,
    /// It is written when it changes, and not before each call. The cheaper one counts.
    at_change: Vec<bool>,
    /// Where the operands begin.
    operands: u32,
    size: u32,
    /// Local variables for operands that have to go out of the way, by type.
    spare: Vec<(ValType, u32)>,
}

impl Plan {
    fn new(flow: &Flow, parameters: usize) -> Plan {
        let rounds = |op: usize| ROUNDS.pow(flow.ops[op].loops.min(6));
        let count = flow.locals.len();
        let (mut at_calls, mut at_changes) = (vec![0u64; count], vec![0u64; count]);
        for (op, all) in &flow.needs {
            all.iter().for_each(|x| at_calls[*x as usize] += rounds(*op));
        }
        for (i, op) in flow.ops.iter().enumerate() {
            if let Kind::Set(x) = op.kind {
                at_changes[x as usize] += rounds(i);
            }
        }
        at_changes[..parameters].iter_mut().for_each(|n| *n += 1);
        let at_change = (0..count).map(|x| at_calls[x] != 0 && at_changes[x] <= at_calls[x]).collect();
        // The large ones first, so that each has its alignment.
        let (mut offsets, mut size) = (vec![0u32; count], 0u32);
        for (ty, bytes) in [(ValType::V128, 16), (ValType::I64, 8), (ValType::I32, 4)] {
            for x in (0..count).filter(|x| at_calls[*x] != 0 && flow.locals[*x] == ty) {
                offsets[x] = size;
                size += bytes;
            }
        }
        let operands = size.next_multiple_of(16);
        let high = flow.saves.iter().flat_map(|s| &s.rest).map(|w| w.at + 1).max().unwrap_or(0);
        let mut spare: Vec<(ValType, u32)> = Vec::new();
        for save in &flow.saves {
            let mut own: Vec<(ValType, u32)> = Vec::new();
            for ty in save.taken.iter().chain(save.rest.iter().map(|w| &w.ty)) {
                match own.iter_mut().find(|(t, _)| t == ty) {
                    Some((_, n)) => *n += 1,
                    None => own.push((*ty, 1)),
                }
            }
            for (ty, n) in own {
                match spare.iter_mut().find(|(t, _)| *t == ty) {
                    Some((_, most)) => *most = n.max(*most),
                    None => spare.push((ty, n)),
                }
            }
        }
        Plan { offsets, at_change, operands, size: operands + high * 16, spare }
    }

    fn first_spare(&self, first: u32) -> Spare {
        let mut at = first;
        let next = |(ty, count): &(ValType, u32)| {
            at += count;
            (*ty, at - count)
        };
        Spare(self.spare.iter().map(next).collect())
    }
}

/// The next free one of each type.
struct Spare(Vec<(ValType, u32)>);

impl Spare {
    fn take(&mut self, ty: ValType) -> u32 {
        let next = self.0.iter_mut().find(|(t, _)| *t == ty).expect("the plan has counted all of them");
        next.1 += 1;
        next.1 - 1
    }
}

fn type_code(ty: ValType) -> u8 {
    match ty {
        ValType::I32 => 0x7f,
        ValType::I64 => 0x7e,
        ValType::F32 => 0x7d,
        ValType::F64 => 0x7c,
        ValType::V128 => 0x7b,
        ValType::Ref(r) if r.is_func_ref() => 0x70,
        ValType::Ref(_) => 0x6f,
    }
}

pub(super) fn unsigned(out: &mut Vec<u8>, mut value: u64) {
    while value > 127 {
        out.push(value as u8 | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

fn signed(out: &mut Vec<u8>, mut value: i64) {
    while !(-64..64).contains(&value) {
        out.push(value as u8 | 128);
        value >>= 7;
    }
    out.push(value as u8 & 127);
}
