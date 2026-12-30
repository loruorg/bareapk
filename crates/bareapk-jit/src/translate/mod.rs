//! From DEX instructions to Cranelift's.
//!
//! Each register of the method becomes up to four variables, one for each [`Bank`]. An instruction writes those that later
//! code reads, so no value moves between the kinds of machine registers without need.

mod basic;
mod calls;
mod memory;

use std::collections::HashMap;

use bareapk_dex::Insn;
use bareapk_vm::compiled::helper::{self, Helper};
use bareapk_vm::compiled::{CompiledCode, INLINED, Inlined, Source, layout};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AliasRegionData, Block, Function, InstBuilder, JumpTableData, MemFlagsData, SigRef, Signature, StackSlot,
    StackSlotData, StackSlotKind, Type, Value, types::*,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};

use crate::flow::{Flow, is_call};
use crate::facts::Facts;
use crate::operands::Bank;
use crate::shape::{Shape, enter_signature, helper_signature, loop_signature, type_of};
use crate::Refused;
use crate::compile::Shared;

/// Parts of memory that no two accesses of different parts share, so that the compiler can keep values from one part while
/// another one changes.
mod region {
    pub const ENV: u32 = 1;
    pub const FRAME: u32 = 2;
    pub const WORDS: u32 = 3;
    /// Classes, methods, and the words of objects that never change.
    pub const FIXED: u32 = 4;
    pub const HEAP_BITS: u32 = 5;
    /// Plus the size of the elements as a power of two.
    pub const ELEMENTS: u32 = 8;
    /// Plus the offset in the object.
    pub const FIELD: u32 = 0x100;
    /// Plus the place.
    pub const STATIC: u32 = 0x8000_0000;
}

/// Where the frame record is.
#[derive(Clone, Copy)]
enum Frame {
    /// On the stack of the machine code.
    Own(StackSlot),
    /// On the stack of the interpreter, whose activation the code finishes.
    Given(Value),
}

/// What a comparison put into a register, for the branch after it.
#[derive(Clone, Copy)]
enum Compared {
    Longs(Value, Value),
    /// The last one is what the instruction gives if a value is no number.
    Floats(Value, Value, i32),
}

/// One method in the machine code.
struct Scope {
    source: Source,
    flow: Flow,
    facts: Facts,
    variables: HashMap<(u16, Bank), Variable>,
    blocks: Vec<Block>,
    /// For each list of handlers, where exceptions go, and the site that stands for the list.
    landings: HashMap<usize, (Block, u32)>,
    caught: Variable,
    result: Option<(Value, u8)>,
    compared: Option<(u16, Compared)>,
}

pub struct Translator<'a> {
    b: FunctionBuilder<'a>,
    shared: &'a Shared,
    code: &'static CompiledCode,
    env: Value,
    base: Value,
    method: Option<Value>,
    frame: Frame,
    /// The frame is only linked where something is called, because the normal way calls nothing.
    lazy: bool,
    /// Exceptions that nobody handles go here.
    exit: Block,
    words: Option<StackSlot>,
    signatures: HashMap<Signature, SigRef>,
    inlined: Vec<Inlined>,
    scope: Scope,
}

/// What to compile.
pub struct Job {
    pub source: Source,
    /// The start of the loop, for code that finishes an activation of the interpreter.
    pub loop_at: Option<u32>,
}

/// Instructions that call nothing on their normal way, if everything that they name is known.
fn is_quiet(source: &Source, i: &Insn) -> bool {
    match i.code {
        0x00..=0x19 | 0x21 | 0x28..=0x4c | 0x4e..=0x51 | 0x7b..=0xe2 => true,
        0x52..=0x58 => source.field(i.index, false, false).is_some(),
        0x59..=0x5f => source.field(i.index, false, true).is_some(),
        0x60..=0x66 => source.field(i.index, true, false).is_some_and(|f| f.start.is_none()),
        0x67..=0x6d => source.field(i.index, true, true).is_some_and(|f| f.start.is_none()),
        _ => false,
    }
}

/// Instructions in a method at most. Larger ones take the compiler too long.
const LARGEST: usize = 12_000;

pub fn translate(
    shared: &Shared,
    job: &Job,
    code: &'static CompiledCode,
    f: &mut Function,
    context: &mut FunctionBuilderContext,
) -> Result<Vec<Inlined>, Refused> {
    let source = job.source;
    let body = source.code().ok_or(Refused::Damaged)?;
    let flow = Flow::new(&body, job.loop_at.unwrap_or(0), LARGEST)?;
    let shape = Shape::of(source.method);
    let mut args = Vec::new();
    let mut register = body.registers.checked_sub(source.words()).ok_or(Refused::Damaged)?;
    for letter in &shape.args {
        args.push((register, *letter));
        register += 1 + u16::from(Bank::of(*letter).is_wide());
    }
    let object = (!source.method.is_static() && job.loop_at.is_none()).then(|| args[0].0);
    let known: &[_] = if job.loop_at.is_none() { &args } else { &[] };
    let facts = Facts::new(source.dex(), &flow, body.registers, source.method.shorty()[0], known, object)?;
    f.signature =
        if job.loop_at.is_some() { loop_signature(shared.conv) } else { shape.signature(shared.conv) };

    let mut b = FunctionBuilder::new(f, context);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let params: Vec<Value> = b.block_params(entry).to_vec();
    let exit = b.create_block();
    b.set_cold_block(exit);
    let blocks = flow.blocks.iter().map(|_| b.create_block()).collect();
    let caught = b.declare_var(I32);
    let quiet = job.loop_at.is_none() && flow.insns.iter().all(|s| s.catches.is_none() && is_quiet(&source, &s.insn));
    let frame = if job.loop_at.is_some() {
        Frame::Given(params[1])
    } else {
        Frame::Own(b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            layout::FRAME_SIZE,
            3,
        )))
    };
    let scope = Scope {
        source,
        flow,
        facts,
        variables: HashMap::new(),
        blocks,
        landings: HashMap::new(),
        caught,
        result: None,
        compared: None,
    };
    let mut t = Translator {
        b,
        shared,
        code,
        env: params[0],
        base: params[0],
        method: job.loop_at.is_none().then(|| params[1]),
        frame,
        lazy: quiet,
        exit,
        words: None,
        signatures: HashMap::new(),
        inlined: Vec::new(),
        scope,
    };
    let fixed = t.fixed();
    t.base = t.b.ins().load(I64, fixed, params[0], layout::ENV_BASE);
    match job.loop_at {
        None => t.start_method(&args, &params[2..]),
        Some(pc) => t.start_loop(pc),
    }
    let first = t.scope.blocks[0];
    t.b.ins().jump(first, &[]);
    t.translate_scope()?;
    t.finish_exit();
    t.b.seal_all_blocks();
    let config = shared.isa.frontend_config();
    t.b.finalize(config);
    Ok(t.inlined)
}

impl Translator<'_> {
    // --- Memory ---

    fn flags(&mut self, region: u32) -> MemFlagsData {
        let data = AliasRegionData { user_id: region, description: "".into() };
        let r = self.b.func.dfg.alias_regions.insert(data);
        MemFlagsData::trusted().with_alias_region(Some(r))
    }

    /// For memory that does not change while the code can see it.
    fn fixed(&mut self) -> MemFlagsData {
        self.flags(region::FIXED).with_readonly(true)
    }

    fn constant(&mut self, v: i64) -> Value {
        self.b.ins().iconst(I64, v)
    }

    fn int(&mut self, v: u32) -> Value {
        self.b.ins().iconst(I32, i64::from(v))
    }

    fn store_frame(&mut self, v: Value, at: i32) {
        let flags = self.flags(region::FRAME);
        match self.frame {
            Frame::Own(slot) => {
                let p = self.b.ins().stack_addr(I64, slot, 0);
                self.b.ins().store(flags, v, p, at)
            }
            Frame::Given(p) => self.b.ins().store(flags, v, p, at),
        };
    }

    fn load_frame(&mut self, ty: Type, at: i32) -> Value {
        let flags = self.flags(region::FRAME);
        match self.frame {
            Frame::Own(slot) => {
                let p = self.b.ins().stack_addr(I64, slot, 0);
                self.b.ins().load(ty, flags, p, at)
            }
            Frame::Given(p) => self.b.ins().load(ty, flags, p, at),
        }
    }

    // --- Start and end ---

    fn start_method(&mut self, args: &[(u16, u8)], values: &[Value]) {
        if !self.lazy {
            let env = self.flags(region::ENV);
            let floor = self.b.ins().load(I64, env, self.env, layout::ENV_FLOOR);
            let sp = self.b.ins().get_stack_pointer(I64);
            let fits = self.b.ins().icmp(IntCC::UnsignedGreaterThan, sp, floor);
            self.guard(fits, |t| {
                // The exception comes from the caller, whose frame is still the youngest.
                t.call_helper(helper::OVERFLOW, &[]);
                t.return_nothing();
            });
            self.link();
            if self.scope.flow.insns.iter().any(|s| is_call(s.insn.code)) {
                self.poll(0);
            }
        }
        for ((register, letter), value) in args.iter().zip(values) {
            let bank = Bank::of(*letter);
            for b in [bank, bank.other()] {
                if self.scope.facts.at_entry.contains(&(*register, b)) {
                    self.define(*register, bank, *value, b.bit());
                }
            }
        }
        for (register, bank) in self.scope.facts.at_entry.clone() {
            let given = args.iter().any(|(r, l)| *r == register && Bank::of(*l).is_wide() == bank.is_wide());
            if !given {
                // Registers start with zeros. Checked code does not read them, but the analysis can think so.
                let zero = self.zero(bank);
                self.define(register, bank, zero, bank.bit());
            }
        }
    }

    fn start_loop(&mut self, pc: u32) {
        let code = self.constant(std::ptr::from_ref(self.code) as i64);
        self.store_frame(code, layout::FRAME_CODE);
        let site = self.constant(pc.into());
        self.store_frame(site, layout::FRAME_SITE);
        let old = self.load_frame(I32, layout::FRAME_FLAGS);
        let flags = self.b.ins().bor_imm_s(old, i64::from(layout::FRAME_IS_COMPILED));
        for (register, bank) in self.scope.facts.at_entry.clone() {
            let at = layout::FRAME_REGISTERS + i32::from(register) * 4;
            // Two registers lie at any multiple of 4.
            let Frame::Given(p) = self.frame else { return };
            let any = MemFlagsData::new().with_notrap();
            let v = self.b.ins().load(bank_type(bank), any, p, at);
            self.define(register, bank, v, bank.bit());
        }
        // From here on the collector does not look at the registers any more.
        self.store_frame(flags, layout::FRAME_FLAGS);
    }

    /// Makes the frame the youngest one.
    fn link(&mut self) {
        let env = self.flags(region::ENV);
        let prev = self.b.ins().load(I64, env, self.env, layout::ENV_FRAME);
        self.store_frame(prev, layout::FRAME_PREV);
        if let Some(m) = self.method {
            self.store_frame(m, layout::FRAME_METHOD);
        }
        let code = self.constant(std::ptr::from_ref(self.code) as i64);
        self.store_frame(code, layout::FRAME_CODE);
        // The flags and the lock behind them, which this frame does not have.
        const { assert!(layout::FRAME_LOCK == layout::FRAME_FLAGS + 4 && cfg!(target_endian = "little")) };
        let flags = self.constant(layout::FRAME_IS_COMPILED.into());
        self.store_frame(flags, layout::FRAME_FLAGS);
        let zero = self.constant(0);
        self.store_frame(zero, layout::FRAME_SITE);
        if let Frame::Own(slot) = self.frame {
            let p = self.b.ins().stack_addr(I64, slot, 0);
            self.b.ins().store(env, p, self.env, layout::ENV_FRAME);
        }
    }

    fn unlink(&mut self) {
        // The interpreter takes its own frame away.
        if matches!(self.frame, Frame::Own(_)) {
            let prev = self.load_frame(I64, layout::FRAME_PREV);
            let env = self.flags(region::ENV);
            self.b.ins().store(env, prev, self.env, layout::ENV_FRAME);
        }
    }

    fn zero(&mut self, bank: Bank) -> Value {
        match bank {
            Bank::Int => self.b.ins().iconst(I32, 0),
            Bank::Long => self.b.ins().iconst(I64, 0),
            Bank::Float => self.b.ins().f32const(0.0),
            Bank::Double => self.b.ins().f64const(0.0),
        }
    }

    /// Returns with an exception pending, so the value does not count.
    fn return_nothing(&mut self) {
        let result = self.b.func.signature.returns.first().map(|p| p.value_type);
        let value = result.map(|ty| match ty {
            F32 => self.zero(Bank::Float),
            F64 => self.zero(Bank::Double),
            ty => self.b.ins().iconst(ty, 0),
        });
        self.b.ins().return_(value.as_slice());
    }

    fn finish_exit(&mut self) {
        self.b.switch_to_block(self.exit);
        self.unlink();
        self.return_nothing();
    }

    fn return_value(&mut self, value: Option<(Value, Bank)>) {
        if !self.lazy {
            self.unlink();
        }
        let raw = matches!(self.frame, Frame::Given(_));
        let value = match value {
            Some((v, bank)) if raw => Some(self.raw_from(v, bank)),
            Some((v, _)) => Some(v),
            None => raw.then(|| self.constant(0)),
        };
        self.b.ins().return_(value.as_slice());
    }

    fn raw_from(&mut self, v: Value, bank: Bank) -> Value {
        match bank {
            Bank::Long => v,
            Bank::Int => self.b.ins().uextend(I64, v),
            _ => {
                let bits = self.convert(v, bank.other());
                self.raw_from(bits, bank.other())
            }
        }
    }

    fn value_from(&mut self, raw: Value, bank: Bank) -> Value {
        match bank {
            Bank::Long => raw,
            Bank::Int => self.b.ins().ireduce(I32, raw),
            _ => {
                let bits = self.value_from(raw, bank.other());
                self.convert(bits, bank)
            }
        }
    }

    // --- Registers ---

    /// The same bits in the other kind of machine register.
    fn convert(&mut self, v: Value, to: Bank) -> Value {
        self.b.ins().bitcast(bank_type(to), MemFlagsData::new(), v)
    }

    fn variable(&mut self, register: u16, bank: Bank) -> Variable {
        let b = &mut self.b;
        *self.scope.variables.entry((register, bank)).or_insert_with(|| b.declare_var(bank_type(bank)))
    }

    fn get(&mut self, register: u16, bank: Bank) -> Value {
        let v = self.variable(register, bank);
        self.b.use_var(v)
    }

    /// Writes a value of a kind to a register, for readers that want the kinds in `wanted`.
    fn define(&mut self, register: u16, bank: Bank, value: Value, wanted: u8) {
        if wanted & bank.bit() != 0 {
            let v = self.variable(register, bank);
            self.b.def_var(v, value);
        }
        let other = bank.other();
        if wanted & other.bit() != 0 {
            let converted = self.convert(value, other);
            let v = self.variable(register, other);
            self.b.def_var(v, converted);
        }
    }

    /// Writes the result of instruction `n`.
    fn set(&mut self, n: usize, bank: Bank, value: Value) {
        let register = self.scope.flow.insns[n].insn.a;
        let wanted = self.scope.facts.wanted[n];
        self.define(register, bank, value, wanted);
    }

    // --- Sites and exceptions ---

    /// The number for a position in the current method.
    fn site(&mut self, pc: u32) -> u32 {
        debug_assert!(pc < INLINED);
        pc
    }

    /// Tells the frame where the code is, before something is called that wants to know.
    fn at_site(&mut self, pc: u32) {
        if self.lazy {
            self.link();
        }
        let site = self.site(pc);
        let site = self.constant(site.into());
        self.store_frame(site, layout::FRAME_SITE);
    }

    /// Goes on if `ok` is not zero. Else `fail` runs, which must leave.
    fn guard(&mut self, ok: Value, fail: impl FnOnce(&mut Self)) {
        let (next, cold) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(cold);
        self.b.ins().brif(ok, next, &[], cold, &[]);
        self.b.switch_to_block(cold);
        self.b.seal_block(cold);
        fail(self);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
    }

    /// The other way round: `rare` runs if `test` is not zero, and then the code goes on.
    fn sometimes(&mut self, test: Value, rare: impl FnOnce(&mut Self)) {
        let (next, cold) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(cold);
        self.b.ins().brif(test, cold, &[], next, &[]);
        self.b.switch_to_block(cold);
        self.b.seal_block(cold);
        rare(self);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
    }

    /// Lets a collection run if one waits.
    fn poll(&mut self, pc: u32) {
        let env = self.flags(region::ENV).with_volatile(true);
        let wanted = self.b.ins().load(I32, env, self.env, layout::ENV_POLL);
        self.sometimes(wanted, |t| {
            t.at_site(pc);
            t.call_helper(helper::STOP, &[]);
            if t.lazy {
                t.unlink();
            }
        });
    }

    /// Where an exception of instruction `n` goes.
    fn landing(&mut self, n: usize) -> Block {
        let step = &self.scope.flow.insns[n];
        let Some(list) = step.catches.filter(|c| !self.scope.flow.catches[*c].is_empty()) else {
            return self.exit;
        };
        if let Some((block, _)) = self.scope.landings.get(&list) {
            return *block;
        }
        let pc = step.pc;
        let block = self.b.create_block();
        self.b.set_cold_block(block);
        let site = self.site(pc);
        self.scope.landings.insert(list, (block, site));
        block
    }

    /// Asks the runtime which handler takes the exception, and goes there.
    fn finish_landings(&mut self) {
        let mut landings: Vec<_> = self.scope.landings.iter().map(|(list, (b, s))| (*list, *b, *s)).collect();
        // The order of a map is not the same in each run, and the code should be.
        landings.sort_unstable();
        for (list, block, site) in landings {
            self.b.switch_to_block(block);
            let site = self.int(site);
            let Some(found) = self.call_helper(helper::HANDLER, &[site]) else { continue };
            let number = self.b.ins().ireduce(I32, found);
            let high = self.b.ins().ushr_imm_s(found, 32);
            let exception = self.b.ins().ireduce(I32, high);
            self.b.def_var(self.scope.caught, exception);
            let handlers = self.scope.flow.catches[list].clone();
            let pool = &mut self.b.func.dfg.value_lists;
            let mut to = |b: Block| cranelift_codegen::ir::BlockCall::new(b, [], pool);
            let table: Vec<_> = handlers.iter().map(|h| to(self.scope.blocks[*h])).collect();
            let data = JumpTableData::new(to(self.exit), &table);
            let table = self.b.create_jump_table(data);
            self.b.ins().br_table(number, table);
        }
    }

    // --- Calls of the runtime ---

    fn signature(&mut self, s: Signature) -> SigRef {
        let b = &mut self.b;
        *self.signatures.entry(s.clone()).or_insert_with(|| b.import_signature(s))
    }

    /// Calls a function of the runtime. The caller cares about the site and exceptions.
    fn call_helper(&mut self, h: Helper, args: &[Value]) -> Option<Value> {
        debug_assert_eq!(h.args.len(), args.len());
        let signature = self.signature(helper_signature(&h, self.shared.conv));
        let address = self.constant(h.address as i64);
        let mut all = vec![self.env];
        all.extend(args);
        let call = self.b.ins().call_indirect(signature, address, &all);
        self.b.inst_results(call).first().copied()
    }

    /// Calls a function that always throws, for instruction `n`.
    fn throw(&mut self, n: usize, h: Helper, args: &[Value]) {
        self.at_site(self.scope.flow.insns[n].pc);
        self.call_helper(h, args);
        let to = self.landing(n);
        self.b.ins().jump(to, &[]);
    }

    /// Calls a function that can throw, for instruction `n`.
    fn call_checked(&mut self, n: usize, h: Helper, args: &[Value]) -> Option<Value> {
        self.at_site(self.scope.flow.insns[n].pc);
        let result = self.call_helper(h, args);
        self.check_exception(n);
        result
    }

    fn check_exception(&mut self, n: usize) {
        let env = self.flags(region::ENV);
        let pending = self.b.ins().load(I32, env, self.env, layout::ENV_EXCEPTION);
        let next = self.b.create_block();
        let to = self.landing(n);
        self.b.ins().brif(pending, to, &[], next, &[]);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
    }

    // --- Blocks ---

    fn translate_scope(&mut self) -> Result<(), Refused> {
        let count = self.scope.blocks.len();
        // How many jumps to each block are still to come. A block is sealed when there are none.
        let mut open = vec![0usize; count];
        self.scope.flow.blocks.iter().flat_map(|b| &b.next).for_each(|to| open[*to] += 1);
        let mut handler = vec![false; count];
        self.scope.flow.catches.iter().flatten().for_each(|h| handler[*h] = true);
        if open[0] == 0 && !handler[0] {
            self.b.seal_block(self.scope.blocks[0]);
        }
        for block in self.scope.flow.order() {
            self.b.switch_to_block(self.scope.blocks[block]);
            self.scope.result = None;
            self.scope.compared = None;
            let range = self.scope.flow.blocks[block].insns.clone();
            if self.scope.flow.blocks[block].is_loop {
                self.poll(self.scope.flow.insns[range.start].pc);
            }
            let end = range.end - 1;
            for n in range {
                self.instruction(n, block)?;
            }
            let last = &self.scope.flow.insns[end].insn;
            if !last.ends_block() && !matches!(last.code, 0x2b | 0x2c | 0x32..=0x3d) {
                let to = self.scope.flow.blocks[block].next[0];
                self.b.ins().jump(self.scope.blocks[to], &[]);
            }
            for to in self.scope.flow.blocks[block].next.clone() {
                open[to] -= 1;
                if open[to] == 0 && !handler[to] {
                    self.b.seal_block(self.scope.blocks[to]);
                }
            }
        }
        self.finish_landings();
        Ok(())
    }

    fn instruction(&mut self, n: usize, block: usize) -> Result<(), Refused> {
        let insn = self.scope.flow.insns[n].insn;
        match insn.code {
            0x00 => {}
            0x0a..=0x0c => {
                let (value, letter) = self.scope.result.take().ok_or(Refused::Damaged)?;
                self.set(n, Bank::of(letter), value);
            }
            0x0d => {
                let value = self.b.use_var(self.scope.caught);
                self.set(n, Bank::Int, value);
            }
            0x0e => self.return_value(None),
            0x0f..=0x11 => {
                let bank = Bank::of(self.scope.source.method.shorty()[0]);
                let value = self.get(insn.a, bank);
                self.return_value(Some((value, bank)));
            }
            0x28..=0x2a => {
                let to = self.scope.flow.blocks[block].next[0];
                self.b.ins().jump(self.scope.blocks[to], &[]);
            }
            0x01..=0x09 | 0x12..=0x19 | 0x7b..=0xe2 | 0x2d..=0x31 => self.compute(n, &insn),
            0x2b | 0x2c | 0x32..=0x3d => self.branch(n, &insn, block)?,
            0x1a..=0x27 | 0x44..=0x6d => self.access(n, &insn)?,
            0x6e..=0x72 | 0x74..=0x78 => self.invoke(n, &insn)?,
            0xfa..=0xff => self.dynamic(n, &insn)?,
            _ => return Err(Refused::Damaged),
        }
        let written = matches!(insn.code, 0x01..=0x0d | 0x12..=0x1c | 0x20..=0x23 | 0x2d..=0x31 | 0x44..=0x4a
            | 0x52..=0x58 | 0x60..=0x66 | 0x7b..=0xe2 | 0xfe | 0xff);
        if let Some((r, _)) = self.scope.compared
            && written
            && !matches!(insn.code, 0x2d..=0x31)
            && (r == insn.a || r == insn.a.wrapping_add(1))
        {
            self.scope.compared = None;
        }
        Ok(())
    }

    // --- Words ---

    /// Memory on the stack for arguments that a function of the runtime takes as words.
    fn words(&mut self, values: &[(Value, u8)]) -> Value {
        const { assert!(cfg!(target_endian = "little")) };
        let count: u32 = values.iter().map(|(_, l)| 1 + u32::from(Bank::of(*l).is_wide())).sum();
        let slot = match self.words {
            Some(s) if self.b.func.sized_stack_slots[s].size >= count * 4 => s,
            _ => {
                let size = (count * 4).max(32);
                let data = StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3);
                let made = self.b.create_sized_stack_slot(data);
                self.words = Some(made);
                made
            }
        };
        let flags = self.flags(region::WORDS).with_aligned(false);
        let p = self.b.ins().stack_addr(I64, slot, 0);
        let mut at = 0;
        for (value, letter) in values {
            self.b.ins().store(flags, *value, p, at);
            at += if Bank::of(*letter).is_wide() { 8 } else { 4 };
        }
        p
    }
}

fn bank_type(bank: Bank) -> Type {
    match bank {
        Bank::Int => I32,
        Bank::Float => F32,
        Bank::Long => I64,
        Bank::Double => F64,
    }
}

/// Machine code between callers that have the arguments in memory and those that have them in registers.
pub mod stub {
    use super::*;

    /// `fn(env, method, words, entry) -> raw`: takes the arguments out of memory and calls `entry`.
    pub fn enter(shared: &Shared, shape: &Shape, f: &mut Function, context: &mut FunctionBuilderContext) {
        f.signature = enter_signature(shared.conv);
        let mut b = FunctionBuilder::new(f, context);
        let p = start(&mut b);
        let (env, method, words, entry) = (p[0], p[1], p[2], p[3]);
        let mut args = vec![env, method];
        let mut at = 0;
        let any = MemFlagsData::new().with_notrap();
        for letter in &shape.args {
            args.push(b.ins().load(type_of(*letter), any, words, at));
            at += if Bank::of(*letter).is_wide() { 8 } else { 4 };
        }
        let signature = b.import_signature(shape.signature(shared.conv));
        let call = b.ins().call_indirect(signature, entry, &args);
        let raw = match b.inst_results(call).first().copied() {
            None => b.ins().iconst(I64, 0),
            Some(v) => match shape.result {
                b'J' => v,
                b'D' => b.ins().bitcast(I64, MemFlagsData::new(), v),
                b'F' => {
                    let bits = b.ins().bitcast(I32, MemFlagsData::new(), v);
                    b.ins().uextend(I64, bits)
                }
                _ => b.ins().uextend(I64, v),
            },
        };
        b.ins().return_(&[raw]);
        b.finalize(shared.isa.frontend_config());
    }

    /// The code for methods that have none: puts the arguments into memory and calls the runtime.
    pub fn leave(shared: &Shared, shape: &Shape, f: &mut Function, context: &mut FunctionBuilderContext) {
        f.signature = shape.signature(shared.conv);
        let mut b = FunctionBuilder::new(f, context);
        let p = start(&mut b);
        let size: u32 = shape.args.iter().map(|l| if Bank::of(*l).is_wide() { 8 } else { 4 }).sum();
        let slot = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size.max(8), 3));
        let words = b.ins().stack_addr(I64, slot, 0);
        let mut at = 0;
        for (letter, value) in shape.args.iter().zip(&p[2..]) {
            b.ins().store(MemFlagsData::new().with_notrap(), *value, words, at);
            at += if Bank::of(*letter).is_wide() { 8 } else { 4 };
        }
        let signature = b.import_signature(helper_signature(&helper::CALL, shared.conv));
        let address = b.ins().iconst(I64, helper::CALL.address as i64);
        let call = b.ins().call_indirect(signature, address, &[p[0], p[1], words]);
        let raw = b.inst_results(call)[0];
        let value = match shape.result {
            b'V' => None,
            b'J' => Some(raw),
            b'D' => Some(b.ins().bitcast(F64, MemFlagsData::new(), raw)),
            b'F' => {
                let bits = b.ins().ireduce(I32, raw);
                Some(b.ins().bitcast(F32, MemFlagsData::new(), bits))
            }
            _ => Some(b.ins().ireduce(I32, raw)),
        };
        b.ins().return_(value.as_slice());
        b.finalize(shared.isa.frontend_config());
    }

    fn start(b: &mut FunctionBuilder) -> Vec<Value> {
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);
        b.block_params(entry).to_vec()
    }
}
