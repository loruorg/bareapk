//! From DEX instructions to Cranelift's.
//!
//! Each register of the method becomes up to four variables, one for each [`Bank`]. An instruction writes those that later
//! code reads, so no value moves between the kinds of machine registers without need.

mod basic;
mod calls;
mod memory;
mod objects;
mod operations;

use std::rc::Rc;

use bareapk_vm::compiled::helper::{self, Helper};
use bareapk_vm::compiled::feedback::HANDED_OVER;
use bareapk_vm::Vm;
use bareapk_vm::compiled::{INLINED, Inlined, LinkTarget, Probe, layout};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AliasRegionData, Block, BlockArg, BlockCall, ExceptionTableData, ExceptionTableItem, ExtFuncData, ExternalName, Function, InstBuilder, JumpTableData, MemFlagsData, SigRef, Signature, SourceLoc,
    StackSlot, StackSlotData, StackSlotKind, Type, Value, types::*,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};

use crate::compile::{CONV, Shared, name_of};
use crate::flow::Kind;
use crate::names::Names;
use crate::objects::Site;
use crate::operands::Bank;
use crate::opt::proof;
use crate::plan::Body;
use crate::shape::{Shape, helper_signature, loop_signature};
use crate::{Map, Refused};

/// Parts of memory that no two accesses of different parts share, so that the compiler can keep values from one part while
/// another one changes.
pub mod region {
    pub const ENV: u32 = 1;
    /// The notes about stores of references.
    pub const CARDS: u32 = 2;
    pub const WORDS: u32 = 3;
    /// Classes, methods, and the words of objects that never change.
    pub const FIXED: u32 = 4;
    pub const HEAP_BITS: u32 = 5;
    pub const NATIVE: u32 = 6;
    /// The lengths of arrays, which never change.
    pub const LENGTH: u32 = 7;
    /// Plus the size of the elements as a power of two.
    pub const ELEMENTS: u32 = 8;
    /// Plus the offset in the object.
    pub const FIELD: u32 = 0x100;
    /// Plus the place.
    pub const STATIC: u32 = 0x8000_0000;
}

/// What a comparison put into a register, for the branch after it.
#[derive(Clone, Copy)]
enum Compared {
    Longs(Value, Value),
    /// The last one is what the instruction gives if a value is no number.
    Floats(Value, Value, i32),
}

/// What a call reaches.
enum Callee {
    Address(Value),
    Code(LinkTarget),
}

/// Where the result of a method goes.
#[derive(Clone, Copy)]
enum Returns {
    /// Out of the machine code.
    Caller,
    /// To the rest of the method that has this one as a part.
    To(Block),
}

/// What the first round of a loop tells about its main part.
#[derive(Default)]
struct Counting {
    /// The counter in the first round.
    start: Option<Value>,
    /// Numbers near the counter, each with the length or limit that it was compared with.
    compared: Vec<(Value, Value)>,
    /// The main part runs below this.
    limit: Option<Variable>,
}

/// One method in the machine code.
struct Scope {
    body: Rc<Body>,
    returns: Returns,
    /// Exceptions that the method does not handle go here.
    outer: Block,
    /// The site of the call, if the method is a part of another one.
    caller: Option<u32>,
    /// The last site, because an instruction can need it several times.
    last_site: Option<(u32, u32)>,
    variables: Map<(u16, Bank), Variable>,
    blocks: Vec<Block>,
    /// The current block runs rarely.
    is_cold: bool,
    /// For each list of handlers, where exceptions go, and the site that stands for the list.
    landings: Map<usize, (Block, u32)>,
    caught: Variable,
    result: Option<(Value, u8)>,
    compared: Option<(u16, Compared)>,
    counting: Vec<Counting>,
}

pub struct Translator<'a> {
    b: FunctionBuilder<'a>,
    shared: &'a Shared,
    vm: &'a Vm,
    names: &'a Names<'a>,
    /// The number of the unit.
    unit: u32,
    env: Value,
    base: Value,
    /// The number of the method that the code is for.
    method: u32,
    /// The code finishes an activation of the interpreter.
    is_loop: bool,
    /// Exceptions that nobody handles go here.
    exit: Block,
    words: Option<StackSlot>,
    /// The frame of a native method while it runs.
    native_frame: Option<StackSlot>,
    signatures: Map<Signature, SigRef>,
    inlined: Vec<Inlined>,
    /// Calls that note the classes of their objects.
    probes: Vec<Probe>,
    /// The instructions that make objects.
    sites: Vec<Site>,
    /// The fields of objects without memory, by the site and the offset.
    fields: Map<(usize, u32), Variable>,
    /// Where the code counts, if it notes anything.
    counter: Option<u32>,
    has_loop: bool,
    scope: Scope,
}

/// What belongs to the code besides its instructions.
pub struct Tables {
    pub inlined: Vec<Inlined>,
    pub probes: Vec<Probe>,
    pub counter: u32,
    pub has_loop: bool,
}

pub fn translate(
    shared: &Shared,
    vm: &Vm,
    names: &Names,
    body: Body,
    sites: Vec<Site>,
    loop_at: Option<u32>,
    unit: u32,
    looks: bool,
    f: &mut Function,
    context: &mut FunctionBuilderContext,
) -> Result<Tables, Refused> {
    let shape = Shape::of(body.source.method);
    let method = body.source.method.number();
    f.signature = if loop_at.is_some() { loop_signature(CONV) } else { shape.signature(CONV) };
    // Cranelift keeps distances from the first position, and one distance stands for no position.
    f.params.ensure_base_srcloc(SourceLoc::new(0));
    let mut b = FunctionBuilder::new(f, context);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let params: Vec<Value> = b.block_params(entry).to_vec();
    let exit = b.create_block();
    b.set_cold_block(exit);
    let scope = Scope::new(&mut b, Rc::new(body), Returns::Caller, exit, None);
    let mut t = Translator {
        b,
        shared,
        vm,
        names,
        unit,
        env: params[0],
        base: params[0],
        method,
        is_loop: loop_at.is_some(),
        exit,
        words: None,
        native_frame: None,
        signatures: Map::default(),
        inlined: Vec::new(),
        probes: Vec::new(),
        sites,
        fields: Map::default(),
        counter: if looks { Some(shared.new_cells(1)?) } else { None },
        has_loop: false,
        scope,
    };
    let fixed = t.fixed();
    t.base = t.b.ins().load(I64, fixed, params[0], layout::ENV_BASE);
    match loop_at {
        None => t.start_method(&shape, &params),
        Some(_) => t.start_loop(params[1]),
    }
    let first = t.scope.blocks[t.scope.body.flow.entry];
    t.b.ins().jump(first, &[]);
    t.translate_scope()?;
    t.finish_exit();
    let config = shared.isa.frontend_config();
    t.b.finalize(config);
    Ok(Tables {
        inlined: t.inlined,
        probes: t.probes,
        counter: t.counter.unwrap_or(0),
        has_loop: t.has_loop,
    })
}

impl Scope {
    fn new(b: &mut FunctionBuilder, body: Rc<Body>, returns: Returns, outer: Block, caller: Option<u32>) -> Scope {
        Scope {
            blocks: body.flow.blocks.iter().map(|_| b.create_block()).collect(),
            is_cold: false,
            counting: body.counted.iter().map(|_| Counting::default()).collect(),
            body,
            returns,
            outer,
            caller,
            last_site: None,
            variables: Map::default(),
            landings: Map::default(),
            caught: b.declare_var(I32),
            result: None,
            compared: None,
        }
    }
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

    // --- Start and end ---

    fn start_method(&mut self, shape: &Shape, params: &[Value]) {
        self.pass_on(shape, params);
        // A method that calls nothing needs little of the stack.
        if !self.scope.body.is_quiet {
            // Other threads set the guard to stop this one.
            let env = self.flags(region::ENV).with_volatile(true);
            let guard = self.b.ins().load(I64, env, self.env, layout::ENV_GUARD);
            let sp = self.b.ins().get_stack_pointer(I64);
            let fits = self.b.ins().icmp(IntCC::UnsignedGreaterThan, sp, guard);
            let (next, slow) = (self.b.create_block(), self.b.create_block());
            self.b.set_cold_block(slow);
            self.b.ins().brif(fits, next, &[], slow, &[]);
            self.b.switch_to_block(slow);
            self.b.seal_block(slow);
            self.at_site(0);
            self.call_or_land(helper::START, &[], self.exit);
            self.b.ins().jump(next, &[]);
            self.b.switch_to_block(next);
            self.b.seal_block(next);
        }
        self.count(None);
        self.start_registers(&params[2..]);
    }

    /// Gives the registers of the current method what they have at its start.
    fn start_registers(&mut self, values: &[Value]) {
        let body = self.scope.body.clone();
        let args = &body.args;
        for ((register, letter), value) in args.iter().zip(values) {
            let bank = Bank::of(*letter);
            for b in [bank, bank.other()] {
                if self.scope.body.facts.at_entry.contains(&(*register, b)) {
                    self.define(*register, bank, *value, b.bit());
                }
            }
        }
        for (register, bank) in self.scope.body.facts.at_entry.clone() {
            let given = args.iter().any(|(r, l)| *r == register && Bank::of(*l).is_wide() == bank.is_wide());
            if !given {
                // Registers start with zeros. Checked code does not read them, but the analysis can think so.
                let zero = self.zero(bank);
                self.define(register, bank, zero, bank.bit());
            }
        }
    }

    fn start_loop(&mut self, registers: Value) {
        for (register, bank) in self.scope.body.facts.at_entry.clone() {
            // Two registers lie at any multiple of 4.
            let any = MemFlagsData::new().with_notrap();
            let v = self.b.ins().load(bank_type(bank), any, registers, i32::from(register) * 4);
            self.define(register, bank, v, bank.bit());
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
        self.b.seal_block(self.exit);
        self.b.set_srcloc(SourceLoc::new(0));
        let frame = self.b.ins().get_frame_pointer(I64);
        self.call_helper(helper::LAND, &[frame]);
        self.return_nothing();
    }

    fn return_value(&mut self, value: Option<(Value, Bank)>) {
        if let Returns::To(block) = self.scope.returns {
            let value = value.map(|(v, _)| v.into());
            self.b.ins().jump(block, value.as_slice());
            return;
        }
        let raw = self.is_loop;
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
        let register = self.scope.body.flow.insns[n].insn.a;
        let wanted = self.scope.body.facts.wanted[n];
        self.define(register, bank, value, wanted);
    }

    // --- Sites and exceptions ---

    /// The number for a position in the current method.
    fn site(&mut self, pc: u32) -> u32 {
        debug_assert!(pc < INLINED);
        let Some(caller) = self.scope.caller else { return pc };
        if let Some((_, site)) = self.scope.last_site.filter(|s| s.0 == pc) {
            return site;
        }
        let site = INLINED | self.inlined.len() as u32;
        self.inlined.push(Inlined { method: self.scope.body.source.method.number(), pc, caller });
        self.scope.last_site = Some((pc, site));
        site
    }

    /// Gives the calls that follow a site, which stack traces and handlers of exceptions need.
    fn at_site(&mut self, pc: u32) {
        let site = self.site(pc);
        self.b.set_srcloc(SourceLoc::new(site));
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
        });
    }

    /// Counts a call or a round of a loop, whose position and head are given. When the count is full, the runtime looks at what
    /// the code has seen, and can have better code for the rest of the activation.
    fn count(&mut self, at_loop: Option<(u32, usize)>) {
        let Some(counter) = self.counter else { return };
        let cell = self.int(counter);
        let cell = self.heap(cell);
        let flags = MemFlagsData::trusted().with_volatile(true);
        let old = self.b.ins().load(I32, flags, cell, 0);
        /// A call takes longer than a round of a loop.
        const CALL: i64 = 8;
        let new = self.b.ins().iadd_imm_s(old, if at_loop.is_some() { 1 } else { CALL });
        self.b.ins().store(flags, new, cell, 0);
        let is_full =
            self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, new, i64::from(self.shared.rounds));
        self.sometimes(is_full, |t| {
            // Only an activation of its own can go on elsewhere, and not a part of another one.
            let at_loop = at_loop.filter(|_| t.scope.caller.is_none());
            t.at_site(at_loop.map_or(0, |(pc, _)| pc));
            let at = t.int(at_loop.map_or(u32::MAX, |(pc, _)| pc));
            let better = t.call_helper(helper::COUNTED, &[at]);
            let live = at_loop.and_then(|(_, block)| t.scope.body.facts.at_loops.get(&block).cloned());
            if let (Some(better), Some(live)) = (better, live) {
                t.sometimes(better, |t| t.hand_over(better, &live));
            }
        });
    }

    /// Code that counts can have a successor. Calls that still come here go on there.
    fn pass_on(&mut self, shape: &Shape, params: &[Value]) {
        let Some(counter) = self.counter else { return };
        let cell = self.int(counter);
        let cell = self.heap(cell);
        let flags = MemFlagsData::trusted().with_volatile(true);
        let word = self.b.ins().load(I64, flags, cell, 0);
        let passed_on = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, word, 0);
        self.sometimes(passed_on, |t| {
            let entry = t.b.ins().load(I32, flags, params[1], layout::METHOD_ENTRY);
            let entry = t.heap(entry);
            let signature = t.signature(shape.signature(CONV));
            t.b.set_srcloc(SourceLoc::new(HANDED_OVER));
            let value = t.call_out(Callee::Address(entry), signature, params, t.exit);
            t.finish_here(value);
        });
    }

    /// Returns from the middle of the code. The caller goes on with a block that nobody reaches.
    fn finish_here(&mut self, value: Option<Value>) {
        self.b.ins().return_(value.as_slice());
        let rest = self.b.create_block();
        self.b.switch_to_block(rest);
        self.b.seal_block(rest);
    }

    /// Finishes the activation in other code, which takes the registers from memory.
    fn hand_over(&mut self, code: Value, live: &[(u16, Bank)]) {
        let count = u32::from(self.scope.body.registers).max(2);
        let data = StackSlotData::new(StackSlotKind::ExplicitSlot, count * 4, 3);
        let slot = self.b.create_sized_stack_slot(data);
        let flags = self.flags(region::WORDS).with_aligned(false);
        let registers = self.b.ins().stack_addr(I64, slot, 0);
        for (register, bank) in live {
            let v = self.get(*register, *bank);
            self.b.ins().store(flags, v, registers, i32::from(*register) * 4);
        }
        let signature = self.signature(loop_signature(CONV));
        self.b.set_srcloc(SourceLoc::new(HANDED_OVER));
        let landing = self.exit;
        let raw = self.call_out(Callee::Address(code), signature, &[self.env, registers], landing);
        let raw = raw.expect("the code of a loop has a result");
        let value = if self.is_loop {
            Some(raw)
        } else {
            let letter = self.scope.body.source.method.shorty()[0];
            (letter != b'V').then(|| self.value_from(raw, Bank::of(letter)))
        };
        self.finish_here(value);
    }

    /// Where an exception of instruction `n` goes.
    fn landing(&mut self, n: usize) -> Block {
        let step = &self.scope.body.flow.insns[n];
        let Some(list) = step.catches.filter(|c| !self.scope.body.flow.catches[*c].is_empty()) else {
            return self.scope.outer;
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
            self.b.seal_block(block);
            self.b.set_srcloc(SourceLoc::new(site));
            let site = self.int(site);
            let Some(found) = self.call_helper(helper::HANDLER, &[site]) else { continue };
            let number = self.b.ins().ireduce(I32, found);
            let high = self.b.ins().ushr_imm_s(found, 32);
            let exception = self.b.ins().ireduce(I32, high);
            self.b.def_var(self.scope.caught, exception);
            let handlers = self.scope.body.flow.catches[list].clone();
            let pool = &mut self.b.func.dfg.value_lists;
            let mut to = |b: Block| cranelift_codegen::ir::BlockCall::new(b, [], pool);
            let table: Vec<_> = handlers.iter().map(|h| to(self.scope.blocks[*h])).collect();
            let data = JumpTableData::new(to(self.scope.outer), &table);
            let table = self.b.create_jump_table(data);
            self.b.ins().br_table(number, table);
        }
    }

    // --- Calls of the runtime ---

    fn signature(&mut self, s: Signature) -> SigRef {
        let b = &mut self.b;
        *self.signatures.entry(s.clone()).or_insert_with(|| b.import_signature(s))
    }

    /// The address of a function of the runtime.
    fn helper(&mut self, number: usize) -> Value {
        let fixed = self.fixed();
        let table = self.b.ins().load(I64, fixed, self.env, layout::ENV_HELPERS);
        self.b.ins().load(I64, fixed, table, number as i32 * 8)
    }

    /// Calls a function of the runtime that does not throw. The caller cares about the site.
    fn call_helper(&mut self, h: Helper, args: &[Value]) -> Option<Value> {
        debug_assert_eq!(h.args.len(), args.len());
        let signature = self.signature(helper_signature(&h, CONV));
        let address = self.helper(h.number);
        let mut all = vec![self.env];
        all.extend(args);
        let call = self.b.ins().call_indirect(signature, address, &all);
        self.b.inst_results(call).first().copied()
    }

    /// Calls something that can throw. After an exception the code goes on at `landing`.
    fn call_out(&mut self, callee: Callee, signature: SigRef, args: &[Value], landing: Block) -> Option<Value> {
        let returns = self.b.func.dfg.signatures[signature].returns.first().map(|r| r.value_type);
        let next = self.b.create_block();
        let result = returns.map(|ty| self.b.append_block_param(next, ty));
        let results = returns.map(|_| BlockArg::TryCallRet(0));
        self.end_with_call(callee, signature, args, (next, results), landing);
        self.b.switch_to_block(next);
        self.b.seal_block(next);
        result
    }

    /// Ends the block with a call that goes on at `next` or, after an exception, at `landing`.
    fn end_with_call(
        &mut self,
        callee: Callee,
        signature: SigRef,
        args: &[Value],
        (next, results): (Block, Option<BlockArg>),
        landing: Block,
    ) {
        let dfg = &mut self.b.func.dfg;
        let next = BlockCall::new(next, results, &mut dfg.value_lists);
        let landing = BlockCall::new(landing, [], &mut dfg.value_lists);
        let table = ExceptionTableData::new(signature, next, [ExceptionTableItem::Default(landing)]);
        let table = dfg.exception_tables.push(table);
        match callee {
            Callee::Address(at) => self.b.ins().try_call_indirect(at, args, table),
            Callee::Code(target) => {
                let name = self.b.func.declare_imported_user_function(name_of(target));
                let data = ExtFuncData {
                    name: ExternalName::user(name),
                    signature,
                    colocated: true,
                    patchable: false,
                };
                let function = self.b.import_function(data);
                self.b.ins().try_call(function, args, table)
            }
        };
    }

    /// Calls a function of the runtime. After an exception the code goes on at `landing`.
    fn call_or_land(&mut self, h: Helper, args: &[Value], landing: Block) -> Option<Value> {
        debug_assert_eq!(h.args.len(), args.len());
        let signature = self.signature(helper_signature(&h, CONV));
        let address = self.helper(h.number);
        let mut all = vec![self.env];
        all.extend(args);
        self.call_out(Callee::Address(address), signature, &all, landing)
    }

    /// Calls a function that always throws, for instruction `n`.
    fn throw(&mut self, n: usize, h: Helper, args: &[Value]) {
        self.at_site(self.scope.body.flow.insns[n].pc);
        let to = self.landing(n);
        self.call_or_land(h, args, to);
        self.b.ins().jump(to, &[]);
    }

    /// Calls a function that can throw, for instruction `n`.
    fn call_checked(&mut self, n: usize, h: Helper, args: &[Value]) -> Option<Value> {
        self.at_site(self.scope.body.flow.insns[n].pc);
        let to = self.landing(n);
        self.call_or_land(h, args, to)
    }

    /// Goes to the handlers of instruction `n` if a native method has left an exception.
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
        self.scope.body.flow.blocks.iter().flat_map(|b| &b.next).for_each(|to| open[*to] += 1);
        let mut handler = vec![false; count];
        self.scope.body.flow.catches.iter().flatten().for_each(|h| handler[*h] = true);
        let mut sealed = vec![false; count];
        let entry = self.scope.body.flow.entry;
        if open[entry] == 0 && !handler[entry] {
            self.b.seal_block(self.scope.blocks[entry]);
            sealed[entry] = true;
        }
        for block in self.scope.body.flow.order() {
            self.b.switch_to_block(self.scope.blocks[block]);
            self.scope.result = None;
            self.scope.compared = None;
            self.scope.is_cold = self.scope.body.flow.blocks[block].is_cold;
            if self.scope.is_cold {
                self.b.set_cold_block(self.scope.blocks[block]);
            }
            let range = self.scope.body.flow.blocks[block].insns.clone();
            if let Some(n) = self.scope.body.counted.iter().position(|c| c.head == block) {
                let start = self.get(self.scope.body.counted[n].counter, Bank::Int);
                self.scope.counting[n].start = Some(start);
            }
            if self.scope.body.flow.blocks[block].is_loop {
                let pc = self.scope.body.flow.insns[range.start].pc;
                self.has_loop = true;
                self.poll(pc);
                self.count(Some((pc, block)));
            }
            match self.scope.body.flow.blocks[block].kind {
                Kind::Code => {
                    let end = range.end - 1;
                    for n in range {
                        self.instruction(n, block)?;
                    }
                    let last = &self.scope.body.flow.insns[end].insn;
                    if !last.ends_block() && !matches!(last.code, 0x2b | 0x2c | 0x32..=0x3d) {
                        let to = self.scope.body.flow.blocks[block].next[0];
                        self.b.ins().jump(self.scope.blocks[to], &[]);
                    }
                }
                Kind::Limit(number) => self.limit(number, block),
                Kind::Guard(number) => self.guard_loop(number, block),
            }
            for to in self.scope.body.flow.blocks[block].next.clone() {
                open[to] -= 1;
                if open[to] == 0 && !handler[to] {
                    self.b.seal_block(self.scope.blocks[to]);
                    sealed[to] = true;
                }
            }
        }
        self.finish_landings();
        for (block, _) in self.scope.blocks.iter().zip(sealed).filter(|b| !b.1) {
            self.b.seal_block(*block);
        }
        Ok(())
    }

    /// Notes that the first round of a loop has compared a number with a length or a limit.
    fn note_comparison(&mut self, n: usize, number: Value, limit: Value) {
        let body = &self.scope.body;
        for (c, counting) in body.counted.iter().zip(&mut self.scope.counting) {
            if c.uses.contains(&n) {
                counting.compared.push((number, limit));
            }
        }
    }

    /// Finds the number below which no comparison of the main part can fail.
    fn limit(&mut self, number: usize, block: usize) {
        let counting = std::mem::take(&mut self.scope.counting[number].compared);
        let start = self.scope.counting[number].start;
        let mut limit: Option<Value> = None;
        for (n, end) in counting {
            // Numbers at a fixed distance from the counter have the same limit, moved by that.
            let distance = start.and_then(|start| proof::distance(self.b.func, start, n));
            let Some(distance) = distance.filter(|d| d.abs() < 1 << 16) else { continue };
            let end = if distance == 0 { end } else { self.b.ins().iadd_imm_s(end, -distance) };
            limit = Some(match limit {
                None => end,
                Some(other) => {
                    let less = self.b.ins().icmp(IntCC::SignedLessThan, other, end);
                    self.b.ins().select(less, other, end)
                }
            });
        }
        let least = i64::from(i32::MIN);
        let limit = match (limit, i64::from(self.scope.body.counted[number].ahead)) {
            (Some(limit), 0) => limit,
            (Some(limit), ahead) => {
                // The last of the rounds behind each other keeps the limit too.
                let fits = self.b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, limit, least + ahead);
                let (lower, least) = (self.b.ins().iadd_imm_s(limit, -ahead), self.b.ins().iconst(I32, least));
                self.b.ins().select(fits, lower, least)
            }
            // Without any, the original loop does all rounds.
            (None, _) => self.b.ins().iconst(I32, least),
        };
        let variable = self.b.declare_var(I32);
        self.b.def_var(variable, limit);
        self.scope.counting[number].limit = Some(variable);
        let to = self.scope.body.flow.blocks[block].next[0];
        self.b.ins().jump(self.scope.blocks[to], &[]);
    }

    fn guard_loop(&mut self, number: usize, block: usize) {
        let counter = self.get(self.scope.body.counted[number].counter, Bank::Int);
        let limit = self.scope.counting[number].limit;
        let limit = limit.map(|v| self.b.use_var(v)).expect("the block with the limit comes first");
        let below = self.b.ins().icmp(IntCC::SignedLessThan, counter, limit);
        let next = &self.scope.body.flow.blocks[block].next;
        let (main, rest) = (self.scope.blocks[next[0]], self.scope.blocks[next[1]]);
        self.b.ins().brif(below, main, &[], rest, &[]);
    }

    fn instruction(&mut self, n: usize, block: usize) -> Result<(), Refused> {
        let insn = self.scope.body.flow.insns[n].insn;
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
                let bank = Bank::of(self.scope.body.source.method.shorty()[0]);
                let value = self.get(insn.a, bank);
                self.return_value(Some((value, bank)));
            }
            0x28..=0x2a => {
                let to = self.scope.body.flow.blocks[block].next[0];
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
