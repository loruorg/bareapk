//! Turns the steps of a shader into machine code. The steps do the same there as in the interpreter, bit by bit.

use std::collections::HashMap;
use std::mem::offset_of;

use cranelift_codegen::Context;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::Offset32;
use cranelift_codegen::ir::types::{F32X4, I8X16, I32, I32X4, I64};
use cranelift_codegen::ir::{
    AbiParam, Block, ConstantData, Endianness, InstBuilder, MemFlagsData, SigRef, Signature, StackSlot,
    StackSlotData, StackSlotKind, Value,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};

use super::code::{Call, Code, LOOK_ARGUMENTS, Lanes, OFFSET, One, Reg, SLOPE_X, Step, TRUE, Two};
use super::frame::{AtomicCall, Frame, Part, number_of_one, number_of_two};
use super::memory::Executable;

type Entry = unsafe extern "C" fn(*const Frame, u32) -> u32;

/// A shader as machine code.
pub struct Compiled {
    code: Executable,
    /// [`Lanes`] of memory for the four, with room for what stays over a barrier.
    pub memory: u32,
}

impl Compiled {
    /// Runs the shader as the interpreter does.
    ///
    /// # Safety
    /// The addresses in the frame belong to memory of the sizes that the code says, and [`memory`](Self::memory) says how
    /// much the four have alone. The parts of uniforms are as long as the code says.
    pub unsafe fn run(&self, frame: &Frame, from: u32) -> u32 {
        // SAFETY: the address is that of a function with this signature, which lives as long as `self`.
        let entry: Entry = unsafe { std::mem::transmute(self.code.address()) };
        // SAFETY: the caller promises what the code needs.
        unsafe { entry(frame, from) }
    }
}

const SIZE: i32 = size_of::<Lanes>() as i32;

fn isa() -> Result<OwnedTargetIsa, String> {
    let mut flags = settings::builder();
    let settings = [
        ("opt_level", "speed"),
        ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        // Windows gives a stack its pages one after the other, so no function may jump over one.
        ("enable_probestack", if cfg!(windows) { "true" } else { "false" }),
        ("probestack_strategy", "inline"),
        ("unwind_info", "false"),
    ];
    for (name, value) in settings {
        flags.set(name, value).map_err(|e| e.to_string())?;
    }
    let builder = cranelift_native::builder()?;
    builder.finish(settings::Flags::new(flags)).map_err(|e| e.to_string())
}

/// Registers whose numbers are needed behind a barrier and come from before one.
fn kept(code: &Code) -> Vec<Reg> {
    let barriers = code.steps.iter().enumerate().filter(|(_, s)| matches!(s, Step::Barrier(_)));
    let places: Vec<usize> = barriers.map(|(i, _)| i).collect();
    let (Some(first), Some(last)) = (places.first(), places.last()) else { return Vec::new() };
    let (mut written, mut read) =
        (vec![false; code.registers as usize], vec![false; code.registers as usize]);
    for (i, step) in code.steps.iter().enumerate() {
        let note = |list: &mut Vec<bool>, r: Reg| list[r as usize] = true;
        // A loop around a barrier makes everything inside of it earlier and later at the same time.
        let is_loop = code.steps.iter().any(|s| matches!(s, Step::Repeat { .. }));
        let (from, to) = operands(code, step);
        if i < *last || is_loop {
            to.into_iter().for_each(|r| note(&mut written, r));
        }
        if i > *first || is_loop {
            from.into_iter().for_each(|r| note(&mut read, r));
        }
    }
    let known = |r: &Reg| code.steps.iter().any(|s| matches!(s, Step::Constant { to, .. } if to == r));
    (0..code.registers).filter(|r| written[*r as usize] && read[*r as usize] && !known(r)).collect()
}

/// The registers that a step reads, and those that it writes.
fn operands(code: &Code, step: &Step) -> (Vec<Reg>, Vec<Reg>) {
    match *step {
        Step::Constant { to, .. }
        | Step::Input { to, .. }
        | Step::Load { to, .. }
        | Step::Uniform { to, .. }
        | Step::BufferSize { to, .. } => (vec![], vec![to]),
        Step::Copy { to, from } => (vec![from], vec![to]),
        Step::One { to, a, .. } | Step::Shift { to, a, .. } => (vec![a], vec![to]),
        Step::Two { to, a, b, .. } => (vec![a, b], vec![to]),
        Step::Select { to, mask, yes, no } => (vec![mask, yes, no], vec![to]),
        Step::Output { from, .. } => (vec![from], vec![]),
        Step::Store { from, mask, .. } => ([Some(from), mask].into_iter().flatten().collect(), vec![]),
        Step::LoadAt { to, index, .. } => (vec![index], vec![to]),
        Step::StoreAt { index, from, mask, .. } => {
            ([Some(index), Some(from), mask].into_iter().flatten().collect(), vec![])
        }
        Step::LoadBuffer { to, at, .. } => (vec![at], vec![to]),
        Step::StoreBuffer { at, from, mask, .. } => (vec![at, from, mask], vec![]),
        Step::Atomic { to, at, value, compare, mask, .. } => (vec![at, value, compare, mask], vec![to]),
        Step::Look(n) => {
            let c = &code.calls[n as usize];
            (
                c.arguments.iter().chain([&c.mask]).flatten().copied().collect(),
                c.to.iter().flatten().copied().collect(),
            )
        }
        Step::SkipUnless { mask, .. } | Step::Repeat { mask, .. } => (vec![mask], vec![]),
        Step::Label(_) | Step::Barrier(_) => (vec![], vec![]),
    }
}

/// The addresses that a shader needs all the time.
struct Places {
    frame: Value,
    inputs: Value,
    outputs: Value,
    memory: Value,
    buffers: Value,
}

struct Compiler<'a> {
    b: FunctionBuilder<'a>,
    code: &'a Code,
    conv: CallConv,
    registers: Vec<Variable>,
    /// Registers that never change.
    known: HashMap<Reg, u32>,
    labels: Vec<Block>,
    places: Places,
    /// The start of each buffer with uniforms.
    uniforms: HashMap<u32, Value>,
    signatures: HashMap<usize, SigRef>,
    /// Room for arguments and results of calls.
    slot: Option<StackSlot>,
    kept: Vec<Reg>,
}

pub fn compile(code: &Code) -> Result<Compiled, String> {
    let isa = isa()?;
    let conv = CallConv::triple_default(isa.triple());
    let mut context = Context::new();
    let mut signature = Signature::new(conv);
    signature.params.extend([AbiParam::new(I64), AbiParam::new(I32)]);
    signature.returns.push(AbiParam::new(I32));
    context.func.signature = signature;
    let mut parts = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut context.func, &mut parts);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let (frame, from) = (b.block_params(start)[0], b.block_params(start)[1]);
    let known = code.steps.iter().filter_map(|s| match s {
        Step::Constant { to, bits } => Some((*to, *bits)),
        _ => None,
    });
    let known: HashMap<Reg, u32> = known.collect();
    let fixed = MemFlagsData::trusted().with_readonly(true);
    let mut address = |at: usize| b.ins().load(I64, fixed, frame, Offset32::new(at as i32));
    let places = Places {
        frame,
        inputs: address(offset_of!(Frame, inputs)),
        outputs: address(offset_of!(Frame, outputs)),
        memory: address(offset_of!(Frame, memory)),
        buffers: address(offset_of!(Frame, buffers)),
    };
    let mut uniforms = HashMap::new();
    for (n, _) in code.uniforms.iter().enumerate().filter(|(_, size)| **size > 0) {
        let at = n * size_of::<Part>() + offset_of!(Part, at);
        uniforms.insert(n as u32, b.ins().load(I64, fixed, places.buffers, Offset32::new(at as i32)));
    }
    let registers = (0..code.registers).map(|_| b.declare_var(I32X4)).collect();
    let labels = (0..code.labels).map(|_| b.create_block()).collect();
    let kept = kept(code);
    let mut c = Compiler {
        b,
        code,
        conv,
        registers,
        known,
        labels,
        places,
        uniforms,
        signatures: HashMap::new(),
        slot: None,
        kept,
    };
    c.body(from);
    c.b.seal_all_blocks();
    c.b.finalize(isa.frontend_config());
    let memory = code.memory + kept_size(code);
    let made = context.compile(&*isa, &mut Default::default()).map_err(|e| format!("{:?}", e.inner))?;
    if !made.buffer.relocs().is_empty() {
        return Err("the code of a shader names something outside of it".into());
    }
    let code = Executable::new(made.code_buffer()).map_err(|e| e.to_string())?;
    Ok(Compiled { code, memory })
}

fn kept_size(code: &Code) -> u32 {
    kept(code).len() as u32
}

impl Compiler<'_> {
    fn body(&mut self, from: Value) {
        // Where the shader goes on behind each barrier.
        let mut behind = HashMap::new();
        for s in &self.code.steps {
            if let Step::Barrier(n) = s {
                behind.insert(*n, self.b.create_block());
            }
        }
        for (n, block) in &behind {
            let is_it = self.b.ins().icmp_imm_u(IntCC::Equal, from, i64::from(*n));
            let next = self.b.create_block();
            self.b.ins().brif(is_it, *block, &[], next, &[]);
            self.b.switch_to_block(next);
        }
        let code = self.code;
        for step in &code.steps {
            if let Step::Barrier(n) = step {
                self.keep(true);
                let n_ = self.b.ins().iconst(I32, i64::from(*n));
                self.b.ins().return_(&[n_]);
                self.b.switch_to_block(behind[n]);
                self.keep(false);
            } else {
                self.step(step);
            }
        }
        let done = self.b.ins().iconst(I32, 0);
        self.b.ins().return_(&[done]);
    }

    /// Stores the registers that are needed behind a barrier, or loads them.
    fn keep(&mut self, store: bool) {
        for (i, r) in self.kept.clone().into_iter().enumerate() {
            let at = Offset32::new((self.code.memory as i32 + i as i32) * SIZE);
            let memory = self.places.memory;
            if store {
                let v = self.get(r);
                self.b.ins().store(MemFlagsData::trusted(), v, memory, at);
            } else {
                let v = self.b.ins().load(I32X4, MemFlagsData::trusted(), memory, at);
                self.b.def_var(self.registers[r as usize], v);
            }
        }
    }

    fn constant(&mut self, lanes: Lanes) -> Value {
        let bytes: Vec<u8> = lanes.iter().flat_map(|v| v.to_le_bytes()).collect();
        let handle = self.b.func.dfg.constants.insert(ConstantData::from(bytes));
        self.b.ins().vconst(I32X4, handle)
    }

    fn get(&mut self, r: Reg) -> Value {
        match self.known.get(&r) {
            Some(bits) => self.constant([*bits; 4]),
            None => self.b.use_var(self.registers[r as usize]),
        }
    }

    fn set(&mut self, r: Reg, v: Value) {
        let v = if self.b.func.dfg.value_type(v) == I32X4 { v } else { self.whole(v) };
        self.b.def_var(self.registers[r as usize], v);
    }

    /// The same bits as numbers with a point.
    fn floats(&mut self, r: Reg) -> Value {
        let v = self.get(r);
        self.b.ins().bitcast(F32X4, MemFlagsData::new(), v)
    }

    fn whole(&mut self, v: Value) -> Value {
        self.b.ins().bitcast(I32X4, MemFlagsData::new(), v)
    }

    /// The numbers of a register in another order.
    fn turned(&mut self, v: Value, order: [u8; 4]) -> Value {
        let little = MemFlagsData::new().with_endianness(Endianness::Little);
        let bytes = self.b.ins().bitcast(I8X16, little, v);
        let mask: Vec<u8> = order.iter().flat_map(|o| (0..4).map(move |i| o * 4 + i)).collect();
        let mask = self.b.func.dfg.immediates.push(ConstantData::from(mask));
        let turned = self.b.ins().shuffle(bytes, bytes, mask);
        self.b.ins().bitcast(F32X4, little, turned)
    }

    fn slot(&mut self) -> StackSlot {
        if let Some(slot) = self.slot {
            return slot;
        }
        // The arguments of a question, the answer, and the mask.
        let size = (LOOK_ARGUMENTS as u32 + 5) * SIZE as u32;
        let slot = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 4));
        self.slot = Some(slot);
        slot
    }

    /// Puts a register on the stack, and gives its address.
    fn put(&mut self, place: i32, r: Reg) -> Value {
        let slot = self.slot();
        let v = self.get(r);
        self.b.ins().stack_store(I64, v, slot, place * SIZE);
        self.b.ins().stack_addr(I64, slot, place * SIZE)
    }

    fn at(&mut self, place: i32) -> Value {
        let slot = self.slot();
        self.b.ins().stack_addr(I64, slot, place * SIZE)
    }

    fn take(&mut self, place: i32, to: Reg) {
        let slot = self.slot();
        let v = self.b.ins().stack_load(I64, I32X4, slot, place * SIZE);
        self.set(to, v);
    }

    /// Calls a function of the frame. `first` is a number in front of the addresses.
    fn call(&mut self, function: usize, first: Option<u32>, addresses: &[Value]) {
        let key = addresses.len() * 2 + usize::from(first.is_some());
        let conv = self.conv;
        let b = &mut self.b;
        let signature = *self.signatures.entry(key).or_insert_with(|| {
            let mut s = Signature::new(conv);
            s.params.extend(first.map(|_| AbiParam::new(I32)));
            s.params.extend(addresses.iter().map(|_| AbiParam::new(I64)));
            b.import_signature(s)
        });
        let fixed = MemFlagsData::trusted().with_readonly(true);
        let to = self.b.ins().load(I64, fixed, self.places.frame, Offset32::new(function as i32));
        let first = first.map(|n| self.b.ins().iconst(I32, i64::from(n)));
        let all: Vec<Value> = first.into_iter().chain(addresses.iter().copied()).collect();
        self.b.ins().call_indirect(signature, to, &all);
    }

    fn part(&mut self, buffer: u32) -> Value {
        self.b.ins().iadd_imm_u(self.places.buffers, i64::from(buffer) * size_of::<Part>() as i64)
    }

    fn step(&mut self, step: &Step) {
        let plain = MemFlagsData::trusted();
        match *step {
            Step::Constant { .. } => {}
            Step::Copy { to, from } => {
                let v = self.get(from);
                self.set(to, v);
            }
            Step::One { step, to, a } if step.is_plain() => self.plain_one(step, to, a),
            Step::One { step, to, a } => {
                let a = self.put(0, a);
                let out = self.at(1);
                self.call(offset_of!(Frame, one), Some(number_of_one(step)), &[a, out]);
                self.take(1, to);
            }
            Step::Two { step, to, a, b } if step.is_plain() => self.plain_two(step, to, a, b),
            Step::Two { step, to, a, b } => {
                let known = self.known.get(&b).copied();
                if let (Two::ShiftLeft | Two::ShiftRightInt | Two::ShiftRightUint, Some(by)) = (step, known) {
                    return self.shift(step, to, a, (by & 31) as u8);
                }
                let (a, b) = (self.put(0, a), self.put(1, b));
                let out = self.at(2);
                self.call(offset_of!(Frame, two), Some(number_of_two(step)), &[a, b, out]);
                self.take(2, to);
            }
            Step::Shift { step, to, a, by } => self.shift(step, to, a, by),
            Step::Select { to, mask, yes, no } => {
                let (mask, yes, no) = (self.get(mask), self.get(yes), self.get(no));
                let v = self.b.ins().bitselect(mask, yes, no);
                self.set(to, v);
            }
            Step::Input { to, at } => {
                let v = self.b.ins().load(I32X4, plain, self.places.inputs, Offset32::new(at as i32 * SIZE));
                self.set(to, v);
            }
            Step::Output { at, from } => {
                let v = self.get(from);
                self.b.ins().store(plain, v, self.places.outputs, Offset32::new(at as i32 * SIZE));
            }
            Step::Load { to, at } => {
                let v = self.b.ins().load(I32X4, plain, self.places.memory, Offset32::new(at as i32 * SIZE));
                self.set(to, v);
            }
            Step::Store { at, from, mask } => {
                let place = Offset32::new(at as i32 * SIZE);
                let mut v = self.get(from);
                if let Some(mask) = mask {
                    let old = self.b.ins().load(I32X4, plain, self.places.memory, place);
                    let mask = self.get(mask);
                    v = self.b.ins().bitselect(mask, v, old);
                }
                self.b.ins().store(plain, v, self.places.memory, place);
            }
            Step::LoadAt { to, first, index, count } => {
                let places = self.lanes_of(first, index, count);
                let mut v = self.constant([0; 4]);
                for (i, at) in places.into_iter().enumerate() {
                    let one = self.b.ins().load(I32, plain, at, Offset32::new(i as i32 * 4));
                    v = self.b.ins().insertlane(v, one, i as u8);
                }
                self.set(to, v);
            }
            Step::StoreAt { first, index, count, from, mask } => {
                let places = self.lanes_of(first, index, count);
                let (from, mask) = (self.get(from), mask.map(|m| self.get(m)));
                for (i, at) in places.into_iter().enumerate() {
                    let place = Offset32::new(i as i32 * 4);
                    let mut one = self.b.ins().extractlane(from, i as u8);
                    if let Some(mask) = mask {
                        let old = self.b.ins().load(I32, plain, at, place);
                        let runs = self.b.ins().extractlane(mask, i as u8);
                        one = self.b.ins().select(runs, one, old);
                    }
                    self.b.ins().store(plain, one, at, place);
                }
            }
            Step::Uniform { to, buffer, at } => {
                let fixed = MemFlagsData::trusted().with_readonly(true);
                let one = self.b.ins().load(I32, fixed, self.uniforms[&buffer], Offset32::new(at as i32));
                let v = self.b.ins().splat(I32X4, one);
                self.set(to, v);
            }
            Step::LoadBuffer { to, buffer, at } => {
                let (part, at, out) = (self.part(buffer), self.put(0, at), self.at(1));
                self.call(offset_of!(Frame, load), None, &[part, at, out]);
                self.take(1, to);
            }
            Step::StoreBuffer { buffer, at, from, mask } => {
                let part = self.part(buffer);
                let (at, from, mask) = (self.put(0, at), self.put(1, from), self.put(2, mask));
                self.call(offset_of!(Frame, store), None, &[part, at, from, mask]);
            }
            Step::BufferSize { to, buffer } => {
                let at = buffer as usize * size_of::<Part>() + offset_of!(Part, len);
                let len = self.b.ins().load(I64, plain, self.places.buffers, Offset32::new(at as i32));
                let most = self.b.ins().iconst(I64, i64::from(u32::MAX));
                let len = self.b.ins().umin(len, most);
                let len = self.b.ins().ireduce(I32, len);
                let v = self.b.ins().splat(I32X4, len);
                self.set(to, v);
            }
            Step::Atomic { step, to, buffer, at, value, compare, mask } => {
                // The registers lie as the fields of `AtomicCall`.
                for (r, field) in [
                    (at, offset_of!(AtomicCall, at)),
                    (value, offset_of!(AtomicCall, value)),
                    (compare, offset_of!(AtomicCall, compare)),
                    (mask, offset_of!(AtomicCall, mask)),
                ] {
                    self.put(field as i32 / SIZE, r);
                }
                let (slot, number) = (self.slot(), self.b.ins().iconst(I32, step as i64));
                self.b.ins().stack_store(I64, number, slot, offset_of!(AtomicCall, step) as i32);
                let (part, call, out) = (self.part(buffer), self.at(0), self.at(LOOK_ARGUMENTS as i32));
                self.call(offset_of!(Frame, atomic), None, &[part, call, out]);
                self.take(LOOK_ARGUMENTS as i32, to);
            }
            Step::Look(n) => self.look(n),
            Step::SkipUnless { mask, to } => {
                let mask = self.get(mask);
                let any = self.b.ins().vany_true(mask);
                let next = self.b.create_block();
                self.b.ins().brif(any, next, &[], self.labels[to as usize], &[]);
                self.b.switch_to_block(next);
            }
            Step::Label(l) => {
                let block = self.labels[l as usize];
                self.b.ins().jump(block, &[]);
                self.b.switch_to_block(block);
            }
            Step::Repeat { mask, to } => {
                let mask = self.get(mask);
                let any = self.b.ins().vany_true(mask);
                let next = self.b.create_block();
                self.b.ins().brif(any, self.labels[to as usize], &[], next, &[]);
                self.b.switch_to_block(next);
            }
            // The body handles these.
            Step::Barrier(_) => {}
        }
    }

    /// The addresses of the four places that an index chooses.
    fn lanes_of(&mut self, first: u32, index: Reg, count: u32) -> [Value; 4] {
        let (index, last) = (self.get(index), self.constant([count - 1; 4]));
        let index = self.b.ins().umin(index, last);
        let start = self.b.ins().iadd_imm_u(self.places.memory, i64::from(first) * i64::from(SIZE));
        [0u8, 1, 2, 3].map(|i| {
            let one = self.b.ins().extractlane(index, i);
            let one = self.b.ins().uextend(I64, one);
            let skip = self.b.ins().ishl_imm_u(one, 4);
            self.b.ins().iadd(start, skip)
        })
    }

    fn look(&mut self, n: u32) {
        let call = &self.code.calls[n as usize];
        for (i, r) in call.arguments.iter().enumerate() {
            match r {
                Some(r) => _ = self.put(i as i32, *r),
                // These are read only when the shader gives them.
                None if (SLOPE_X..OFFSET).contains(&i) => {}
                // The room has what an earlier call left there.
                None => {
                    let (slot, none) = (self.slot(), self.constant([0; 4]));
                    self.b.ins().stack_store(I64, none, slot, i as i32 * SIZE);
                }
            }
        }
        let (answer, mask) = (LOOK_ARGUMENTS as i32, LOOK_ARGUMENTS as i32 + 4);
        match call.mask {
            Some(r) => _ = self.put(mask, r),
            None => {
                let (slot, all) = (self.slot(), self.constant([TRUE; 4]));
                self.b.ins().stack_store(I64, all, slot, mask * SIZE);
            }
        }
        let fixed = MemFlagsData::trusted().with_readonly(true);
        let mut load =
            |field: usize| self.b.ins().load(I64, fixed, self.places.frame, Offset32::new(field as i32));
        let (calls, pictures) = (load(offset_of!(Frame, calls)), load(offset_of!(Frame, pictures)));
        let call_at = self.b.ins().iadd_imm_u(calls, n as i64 * size_of::<Call>() as i64);
        let (arguments, out, mask) = (self.at(0), self.at(answer), self.at(mask));
        self.call(offset_of!(Frame, answer), None, &[pictures, call_at, arguments, out, mask]);
        for (i, r) in call.to.iter().enumerate() {
            if let Some(r) = r {
                self.take(answer + i as i32, *r);
            }
        }
    }

    fn shift(&mut self, step: Two, to: Reg, a: Reg, by: u8) {
        let (a, by) = (self.get(a), i64::from(by));
        let v = match step {
            Two::ShiftLeft => self.b.ins().ishl_imm_u(a, by),
            Two::ShiftRightInt => self.b.ins().sshr_imm_u(a, by),
            _ => self.b.ins().ushr_imm_u(a, by),
        };
        self.set(to, v);
    }

    fn plain_one(&mut self, step: One, to: Reg, a: Reg) {
        let v = match step {
            One::Not => {
                let a = self.get(a);
                self.b.ins().bnot(a)
            }
            One::INeg => {
                let a = self.get(a);
                self.b.ins().ineg(a)
            }
            One::IAbs => {
                let a = self.get(a);
                self.b.ins().iabs(a)
            }
            One::FromInt => {
                let a = self.get(a);
                self.b.ins().fcvt_from_sint(F32X4, a)
            }
            One::FromUint => {
                let a = self.get(a);
                self.b.ins().fcvt_from_uint(F32X4, a)
            }
            One::SlopeX | One::SlopeY => {
                let v = self.floats(a);
                let (from, to) = if step == One::SlopeX {
                    ([0, 0, 2, 2], [1, 1, 3, 3])
                } else {
                    ([0, 1, 0, 1], [2, 3, 2, 3])
                };
                let (from, to) = (self.turned(v, from), self.turned(v, to));
                self.b.ins().fsub(to, from)
            }
            _ => {
                let a = self.floats(a);
                let ins = self.b.ins();
                match step {
                    One::Neg => ins.fneg(a),
                    One::Abs => ins.fabs(a),
                    One::Sqrt => ins.sqrt(a),
                    One::Ceil => ins.ceil(a),
                    One::Floor => ins.floor(a),
                    One::Trunc => ins.trunc(a),
                    One::Round => ins.nearest(a),
                    One::ToInt => ins.fcvt_to_sint_sat(I32X4, a),
                    _ => ins.fcvt_to_uint_sat(I32X4, a),
                }
            }
        };
        self.set(to, v);
    }

    fn plain_two(&mut self, step: Two, to: Reg, a: Reg, b: Reg) {
        let whole = |c: &mut Self| (c.get(a), c.get(b));
        let v = match step {
            Two::Add | Two::Sub | Two::Mul | Two::Div => {
                let (a, b) = (self.floats(a), self.floats(b));
                let ins = self.b.ins();
                match step {
                    Two::Add => ins.fadd(a, b),
                    Two::Sub => ins.fsub(a, b),
                    Two::Mul => ins.fmul(a, b),
                    _ => ins.fdiv(a, b),
                }
            }
            Two::Min | Two::Max => {
                let (x, y) = (self.floats(a), self.floats(b));
                let test = if step == Two::Min { FloatCC::LessThan } else { FloatCC::GreaterThan };
                let mask = self.b.ins().fcmp(test, x, y);
                let (a, b) = whole(self);
                self.b.ins().bitselect(mask, a, b)
            }
            Two::Less | Two::LessEqual | Two::Equal | Two::NotEqual => {
                let (a, b) = (self.floats(a), self.floats(b));
                let test = match step {
                    Two::Less => FloatCC::LessThan,
                    Two::LessEqual => FloatCC::LessThanOrEqual,
                    Two::Equal => FloatCC::Equal,
                    _ => FloatCC::NotEqual,
                };
                self.b.ins().fcmp(test, a, b)
            }
            _ => {
                let (a, b) = whole(self);
                let ins = self.b.ins();
                match step {
                    Two::IAdd => ins.iadd(a, b),
                    Two::ISub => ins.isub(a, b),
                    Two::IMul => ins.imul(a, b),
                    Two::IMin => ins.smin(a, b),
                    Two::IMax => ins.smax(a, b),
                    Two::UMin => ins.umin(a, b),
                    Two::UMax => ins.umax(a, b),
                    Two::ILess => ins.icmp(IntCC::SignedLessThan, a, b),
                    Two::ILessEqual => ins.icmp(IntCC::SignedLessThanOrEqual, a, b),
                    Two::ULess => ins.icmp(IntCC::UnsignedLessThan, a, b),
                    Two::ULessEqual => ins.icmp(IntCC::UnsignedLessThanOrEqual, a, b),
                    Two::IEqual => ins.icmp(IntCC::Equal, a, b),
                    Two::INotEqual => ins.icmp(IntCC::NotEqual, a, b),
                    Two::And => ins.band(a, b),
                    Two::Or => ins.bor(a, b),
                    Two::Xor => ins.bxor(a, b),
                    _ => ins.band_not(a, b),
                }
            }
        };
        self.set(to, v);
    }
}
